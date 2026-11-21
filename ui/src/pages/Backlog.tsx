import { useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { BacklogTable } from "@/components/BacklogTable";
import { FilterBar } from "@/components/FilterBar";
import { LoadError } from "@/components/LoadError";
import { Skeleton } from "@/components/ui/skeleton";
import { fetchPings, fetchTasks } from "@/lib/api";
import { hasFilters, matchesFilters } from "@/lib/filters";
import { resolveDateRange } from "@/lib/dateRange";
import { useSearch } from "@/lib/search";
import { buildTree } from "@/lib/tree";
import { useFilters } from "@/lib/useFilters";

function BacklogSkeleton() {
  return (
    <div data-testid="backlog-skeleton" role="group" aria-busy="true" aria-label="Loading the backlog" className="space-y-2 rounded-lg border bg-card p-3">
      {[0, 1, 2, 3, 4, 5].map((i) => (
        <div key={i} className="flex items-center gap-3">
          <Skeleton className="h-5 w-12" />
          <Skeleton className="h-5 flex-1" style={{ maxWidth: `${85 - (i % 3) * 20}%` }} />
          <Skeleton className="hidden h-5 w-24 sm:block" />
        </div>
      ))}
    </div>
  );
}

/** `/`: the backlog as a live tree, Epic > Feature > Story > Task/Bug. Read-only. */
export function Backlog() {
  const { filters, setFilters, clearFilters } = useFilters();
  const query = useQuery({ queryKey: ["tasks"], queryFn: ({ signal }) => fetchTasks(signal) });
  const pings = useQuery({ queryKey: ["pings"], queryFn: ({ signal }) => fetchPings(signal) });
  const tasks = query.data;

  // Filtering happens here, on the full list, so changing a filter never waits for the server.
  // The search text is looked for in everything written about the items (the server's search); until its answer is in, in the titles.
  const search = useSearch(filters.q);
  const dateRange = resolveDateRange(filters.range, new Date(), filters.rangeFrom, filters.rangeTo);
  const roots = useMemo(() => (tasks ? buildTree(tasks, (t) => matchesFilters(t, filters, { hits: search.hits, dateRange })) : []), [tasks, filters, search.hits, dateRange]);

  return (
    <main className="container space-y-4 py-6">
      <h1 className="text-xl font-semibold tracking-tight">Backlog</h1>
      <FilterBar tasks={tasks ?? []} filters={filters} onChange={setFilters} onClear={() => clearFilters()} />

      {query.isError && <LoadError hasData={!!tasks} onRetry={() => void query.refetch()} />}

      {query.isPending && <BacklogSkeleton />}

      {tasks && tasks.length === 0 && (
        <p className="rounded-lg border border-dashed p-8 text-center text-muted-foreground">
          No items yet. Items created with the drtasks CLI show up here by themselves.
        </p>
      )}
      {tasks && tasks.length > 0 && roots.length === 0 && (
        <p className="rounded-lg border border-dashed p-8 text-center text-muted-foreground">
          {hasFilters(filters)
            ? 'No items match these filters. Use "Clear filters" to see everything.'
            : "Nothing to show."}
        </p>
      )}
      {search.result && search.result.total > search.result.shown && (
        <p className="text-sm text-muted-foreground">{`Showing the best ${search.result.shown} of ${search.result.total} matches for the search.`}</p>
      )}
      {tasks && roots.length > 0 && <BacklogTable roots={roots} total={tasks.length} pings={pings.data ?? {}} matches={search.hits} />}
    </main>
  );
}

