import { useMemo } from "react";
import { useSearchParams } from "react-router-dom";
import { LoadError } from "@/components/LoadError";
import { RoleWarnings } from "@/components/RoleWarnings";
import { SessionFilterBar } from "@/components/SessionFilterBar";
import { SessionCard } from "@/components/SessionCard";
import { Skeleton } from "@/components/ui/skeleton";
import { AccountsStrip } from "@/components/AccountsStrip";
import { accountsOfProject } from "@/lib/accounts";
import { ofProject, useProjectSelection } from "@/lib/project";
import { EMPTY_SESSION_FILTERS, matchesSessionFilters, parseSessionFilters, withSessionFilters } from "@/lib/sessionFilters";
import { fetchAccounts } from "@/lib/api";
import { useQuery } from "@tanstack/react-query";
import { useSessionsData } from "@/lib/useSessions";

function SessionsSkeleton() {
  return (
    <div data-testid="sessions-skeleton" role="group" aria-busy="true" aria-label="Loading the sessions" className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
      {[0, 1, 2].map((i) => (
        <Skeleton key={i} className="h-32 w-full" />
      ))}
    </div>
  );
}

/**
 * `/sessions`: who is registered, what each session is doing and who is not getting work. Read-only.
 * With a project chosen in the header (`?project=`) it lists the sessions of that project only, and
 * the role warnings look at its items and sessions only.
 */
export function Sessions() {
  const [params, setParams] = useSearchParams();
  const { project, select } = useProjectSelection();
  const { sessions, tasks, heldSince, pings } = useSessionsData();
  const tasksById = useMemo(() => new Map((tasks.data ?? []).map((t) => [t.id, t])), [tasks.data]);
  const filters = useMemo(() => parseSessionFilters(params), [params]);
  const allSessions = useMemo(() => sessions.data ?? [], [sessions.data]);
  const shownSessions = useMemo(() => allSessions.filter((session) => matchesSessionFilters(session, filters)), [allSessions, filters]);
  const shownTasks = useMemo(() => ofProject(tasks.data ?? [], project), [tasks.data, project]);
  const accounts = useQuery({ queryKey: ["accounts"], queryFn: ({ signal }) => fetchAccounts(signal) });
  const shownAccounts = useMemo(
    () => accountsOfProject(accounts.data ?? [], sessions.data ?? [], project),
    [accounts.data, sessions.data, project],
  );

  return (
    <main className="container space-y-4 py-6">
      <h1 className="text-xl font-semibold tracking-tight">Sessions</h1>

      <SessionFilterBar
        sessions={allSessions}
        filters={filters}
        onChange={(next, replace) => {
          if (next.project !== filters.project) select(next.project);
          setParams((prev) => withSessionFilters(prev, next), { replace });
        }}
        onClear={() => {
          select("");
          setParams((prev) => withSessionFilters(prev, EMPTY_SESSION_FILTERS));
        }}
      />

      {sessions.data && <p aria-live="polite" className="text-sm text-muted-foreground">Showing {shownSessions.length} of {allSessions.length} sessions</p>}

      {sessions.data && tasks.data && <RoleWarnings tasks={shownTasks} sessions={shownSessions} />}

      {sessions.isError && <LoadError hasData={!!sessions.data} onRetry={() => void sessions.refetch()} />}
      {sessions.isPending && <SessionsSkeleton />}

      <AccountsStrip accounts={shownAccounts} unaccounted={shownSessions.filter((s) => !s.account).length} />

      {sessions.data && shownSessions.length === 0 && allSessions.length > 0 && (
        <p className="rounded-lg border border-dashed p-8 text-center text-muted-foreground">
          {filters.project && !allSessions.some((session) => session.project === filters.project)
            ? <>No session is registered in project <span className="font-medium">{filters.project}</span> yet.</>
            : "No sessions match these filters."}
        </p>
      )}
      {sessions.data && allSessions.length === 0 && (
        <p className="rounded-lg border border-dashed p-8 text-center text-muted-foreground">
          {project ? (
            <>
              No session is registered in project <span className="font-medium">{project}</span> yet. A session shows up here when it runs <code className="font-mono">drtasks register</code> in that project.
            </>
          ) : (
            <>
              No sessions are registered yet. A session shows up here when it runs <code className="font-mono">drtasks register</code>.
            </>
          )}
        </p>
      )}
      {sessions.data && shownSessions.length > 0 && (
        <ul aria-label="Sessions" className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {shownSessions.map((s) => (
            <SessionCard key={s.name} session={s} tasksById={tasksById} heldSince={heldSince.data ?? {}} pings={pings.data ?? {}} />
          ))}
        </ul>
      )}
    </main>
  );
}
