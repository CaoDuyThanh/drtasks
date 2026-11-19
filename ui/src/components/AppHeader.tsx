import { useQuery } from "@tanstack/react-query";
import { Link, NavLink, useSearchParams } from "react-router-dom";
import { ThemeToggle } from "@/components/ThemeToggle";
import { Select } from "@/components/ui/input";
import { NotAvailable } from "@/components/CostSection";
import { fetchOverview, fetchTasks } from "@/lib/api";
import { pointsPerMillion } from "@/lib/cost";
import { EMPTY_FILTERS, filtersToParams, parseFilters } from "@/lib/filters";
import { points } from "@/lib/format";
import { useConnection, type Connection } from "@/lib/live";
import { useProjectSelection } from "@/lib/project";
import { STATUSES, statusInfo, type StatusGroup } from "@/lib/status";
import { cn } from "@/lib/utils";

const CONNECTION_TEXT: Record<Connection, string> = {
  connecting: "Connecting…",
  live: "Live",
  reconnecting: "Reconnecting…",
};

const DOT: Record<StatusGroup, string> = {
  todo: "bg-status-todo",
  blocked: "bg-status-blocked",
  active: "bg-status-active",
  review: "bg-status-review",
  stalled: "bg-status-stalled",
  done: "bg-status-done",
  cancelled: "bg-status-cancelled",
};

function ConnectionIndicator() {
  const connection = useConnection();
  return (
    <div role="status" data-testid="connection" className="flex items-center gap-2 text-sm text-muted-foreground">
      <span
        aria-hidden="true"
        className={cn("h-2.5 w-2.5 rounded-full", connection === "live" ? "bg-status-done" : "animate-pulse bg-status-blocked")}
      />
      {CONNECTION_TEXT[connection]}
    </div>
  );
}

const queryString = (params: URLSearchParams) => {
  const q = params.toString();
  return q ? `?${q}` : "";
};

/** The statuses that have work items, known ones first in the order of an item's life. */
function statusesWithItems(byStatus: Record<string, number>): string[] {
  const known = STATUSES.map((s) => s.key).filter((k) => (byStatus[k] ?? 0) > 0);
  const unknown = Object.keys(byStatus)
    .filter((k) => !STATUSES.some((s) => s.key === k) && byStatus[k] > 0)
    .sort();
  return [...known, ...unknown];
}

/**
 * On every page: the title and the three views, the connection and the theme; then the project
 * selector (remembered), the done/total points and percent of that project, and the work items
 * per status as chips that open the backlog filtered by that status.
 */
export function AppHeader() {
  const [params] = useSearchParams();
  const { project, select } = useProjectSelection();
  const { data, isError } = useQuery({
    queryKey: ["overview", project ?? null],
    queryFn: ({ signal }) => fetchOverview(project, signal),
  });

  // The items of the selected project: the cost figure is worked out from them (the same query the
  // backlog and the board use, so it is usually already there)
  const items = useQuery({ queryKey: ["tasks"], queryFn: ({ signal }) => fetchTasks(signal) });
  const perMillion = items.data ? pointsPerMillion(project ? items.data.filter((t) => t.project === project) : items.data) : null;

  // The views share their filters: a link to another view carries them. The sessions page has no
  // filters, but keeps the project, so the header stays the same.
  const filters = parseFilters(params);
  const filterSearch = queryString(filtersToParams(filters));
  const projectSearch = queryString(filtersToParams({ ...EMPTY_FILTERS, project: filters.project }));
  const views = [
    { to: { pathname: "/", search: filterSearch }, label: "Backlog", end: true },
    { to: { pathname: "/kanban", search: filterSearch }, label: "Kanban", end: false },
    { to: { pathname: "/gantt", search: filterSearch }, label: "Gantt", end: false },
    { to: { pathname: "/sessions", search: projectSearch }, label: "Sessions", end: false },
    { to: { pathname: "/dashboard", search: projectSearch }, label: "Dashboard", end: false },
  ];

  const projects = data ? [...new Set([...data.projects, ...(project ? [project] : [])])] : project ? [project] : [];
  const percent = data && data.totals.total_points > 0 ? Math.round((data.totals.done_points / data.totals.total_points) * 100) : 0;

  return (
    <header className="border-b bg-card">
      <div className="container flex flex-wrap items-center gap-x-6 gap-y-2 py-3">
        <Link to="/" className="rounded-sm text-lg font-semibold tracking-tight focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
          drtasks
        </Link>

        <nav aria-label="Views" className="flex gap-1">
          {views.map((view) => (
            <NavLink
              key={view.label}
              to={view.to}
              end={view.end}
              className={({ isActive }) =>
                cn(
                  "rounded-md px-3 py-1.5 text-sm font-medium transition-colors hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
                  isActive ? "bg-secondary text-secondary-foreground" : "text-muted-foreground",
                )
              }
            >
              {view.label}
            </NavLink>
          ))}
        </nav>

        <div className="ml-auto flex items-center gap-2">
          <ConnectionIndicator />
          <ThemeToggle />
        </div>
      </div>

      <div className="container flex flex-wrap items-center gap-x-6 gap-y-2 pb-3">
        <div className="flex items-center gap-2">
          <label htmlFor="header-project" className="text-xs font-medium text-muted-foreground">
            Project
          </label>
          <Select id="header-project" value={project ?? ""} onChange={(e) => select(e.target.value)} className="h-8 w-auto min-w-[9rem] py-0 text-sm">
            <option value="">All projects</option>
            {projects.map((p) => (
              <option key={p} value={p}>
                {p}
              </option>
            ))}
          </Select>
        </div>

        <div className="flex min-w-[17rem] flex-1 items-center gap-3 text-sm">
          {data ? (
            <>
              <div className="min-w-0">
                <p className="font-medium">{`${points(data.totals.done_points)} of ${points(data.totals.total_points)} points done`}</p>
                {data.totals.unpointed > 0 && (
                  <p className="text-xs text-muted-foreground">
                    {data.totals.unpointed === 1 ? "1 item without points" : `${data.totals.unpointed} items without points`}
                  </p>
                )}
                {perMillion && (
                  <p
                    data-testid="points-per-million"
                    className="text-xs text-muted-foreground"
                    title="Points of the done work items with complete cost data, per million tokens (output + cache writes + fresh input; cache reads are not counted). An item with unknown counts is left out, never counted as 0."
                  >
                    {perMillion.value === null ? (
                      <>
                        Points per million tokens: <NotAvailable />
                      </>
                    ) : (
                      `${perMillion.value.toFixed(1)} points per million tokens, based on ${perMillion.items} ${perMillion.items === 1 ? "item" : "items"}`
                    )}
                  </p>
                )}
              </div>
              <span className="tabular-nums text-muted-foreground">{`${percent}%`}</span>
              <div
                role="progressbar"
                aria-label="Points done"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={percent}
                className="hidden h-2 w-32 shrink-0 overflow-hidden rounded-full bg-secondary sm:block"
              >
                <div className="h-full bg-status-done" style={{ width: `${percent}%` }} />
              </div>
            </>
          ) : (
            <span className="text-muted-foreground">{isError ? "Totals unavailable" : "Loading totals…"}</span>
          )}
        </div>

        {data && statusesWithItems(data.by_status).length > 0 && (
          <ul aria-label="Work items by status" className="flex flex-wrap gap-1.5">
            {statusesWithItems(data.by_status).map((status) => {
              const { label, group } = statusInfo(status);
              const search = queryString(filtersToParams({ ...EMPTY_FILTERS, project: project ?? "", status }));
              return (
                <li key={status}>
                  <Link
                    to={{ pathname: "/", search }}
                    className="inline-flex items-center gap-1.5 rounded-full border bg-background px-2.5 py-0.5 text-xs transition-colors hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    <span aria-hidden="true" className={cn("h-2 w-2 rounded-full", DOT[group])} />
                    {label} <strong className="font-semibold tabular-nums">{data.by_status[status]}</strong>
                  </Link>
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </header>
  );
}
