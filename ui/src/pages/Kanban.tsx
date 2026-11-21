import { useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { Board } from "@/components/Board";
import { FilterBar } from "@/components/FilterBar";
import { LoadError } from "@/components/LoadError";
import { Select } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { fetchPings, fetchTasks } from "@/lib/api";
import { isWorkItem, LANE_OPTIONS, parseLane } from "@/lib/board";
import { hasFilters, matchesFilters } from "@/lib/filters";
import { resolveDateRange } from "@/lib/dateRange";
import { useSearch } from "@/lib/search";
import { useFilters } from "@/lib/useFilters";

function BoardSkeleton() {
  return (
    <div data-testid="board-skeleton" role="group" aria-busy="true" aria-label="Loading the board" className="flex gap-3 overflow-hidden rounded-lg border bg-card p-3">
      {[0, 1, 2, 3].map((i) => (
        <div key={i} className="w-64 shrink-0 space-y-2">
          <Skeleton className="h-5 w-32" />
          <Skeleton className="h-20 w-full" />
          <Skeleton className="h-20 w-full" />
        </div>
      ))}
    </div>
  );
}

/** `/kanban`: the work items as cards in columns by status, optionally in swimlanes. Read-only. */
export function Kanban() {
  const { filters, params, setFilters, setParam } = useFilters();
  const laneBy = parseLane(params.get("lane"));
  const showEmpty = params.get("empty") === "1";

  const tasks = useQuery({ queryKey: ["tasks"], queryFn: ({ signal }) => fetchTasks(signal) });
  const pings = useQuery({ queryKey: ["pings"], queryFn: ({ signal }) => fetchPings(signal) });
  const all = tasks.data;

  const workItems = useMemo(() => (all ?? []).filter(isWorkItem), [all]);
  const search = useSearch(filters.q);
  const dateRange = resolveDateRange(filters.range, new Date(), filters.rangeFrom, filters.rangeTo);
  const items = useMemo(() => workItems.filter((t) => matchesFilters(t, filters, { hideCancelled: true, hits: search.hits, dateRange })), [workItems, filters, search.hits, dateRange]);

  return (
    <main className="container max-w-none space-y-4 py-6">
      <h1 className="text-xl font-semibold tracking-tight">Kanban</h1>
      <FilterBar tasks={all ?? []} filters={filters} onChange={setFilters} showCancelledSwitch />

      <div className="flex flex-wrap items-end gap-4">
        <div className="flex min-w-[10rem] flex-col gap-1">
          <label htmlFor="lane-by" className="text-xs font-medium text-muted-foreground">
            Group by
          </label>
          <Select id="lane-by" value={laneBy} onChange={(e) => setParam("lane", e.target.value === "none" ? null : e.target.value)}>
            {LANE_OPTIONS.map((o) => (
              <option key={o.value} value={o.value}>
                {o.label}
              </option>
            ))}
          </Select>
        </div>
        <label className="flex items-center gap-2 pb-2 text-sm">
          <input
            type="checkbox"
            className="h-4 w-4 accent-primary"
            checked={showEmpty}
            onChange={(e) => setParam("empty", e.target.checked ? "1" : null)}
          />
          Show empty columns
        </label>
      </div>

      {tasks.isError && <LoadError hasData={!!all} onRetry={() => void tasks.refetch()} />}
      {tasks.isPending && <BoardSkeleton />}

      {all && all.length === 0 && (
        <p className="rounded-lg border border-dashed p-8 text-center text-muted-foreground">
          No items yet. Items created with the drtasks CLI show up here by themselves.
        </p>
      )}
      {all && all.length > 0 && workItems.length === 0 && (
        <p className="rounded-lg border border-dashed p-8 text-center text-muted-foreground">
          No work items yet. Only tasks and bugs are cards; epics, features and stories are not.
        </p>
      )}
      {workItems.length > 0 && items.length === 0 && (
        <p className="rounded-lg border border-dashed p-8 text-center text-muted-foreground">
          {hasFilters(filters) ? 'No items match these filters. Use "Clear filters" to see everything.' : "Nothing to show."}
        </p>
      )}
      {all && items.length > 0 && <Board items={items} all={all} laneBy={laneBy} showEmpty={showEmpty} pings={pings.data ?? {}} matches={search.hits} />}
    </main>
  );
}
