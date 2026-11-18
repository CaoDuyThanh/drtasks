import { useMemo } from "react";
import { LoadError } from "@/components/LoadError";
import { RoleWarnings } from "@/components/RoleWarnings";
import { SessionCard } from "@/components/SessionCard";
import { Skeleton } from "@/components/ui/skeleton";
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

/** `/sessions`: who is registered, what each session is doing and who is not getting work. Read-only. */
export function Sessions() {
  const { sessions, tasks, heldSince, pings } = useSessionsData();
  const tasksById = useMemo(() => new Map((tasks.data ?? []).map((t) => [t.id, t])), [tasks.data]);

  return (
    <main className="container space-y-4 py-6">
      <h1 className="text-xl font-semibold tracking-tight">Sessions</h1>

      {sessions.data && tasks.data && <RoleWarnings tasks={tasks.data} sessions={sessions.data} />}

      {sessions.isError && <LoadError hasData={!!sessions.data} onRetry={() => void sessions.refetch()} />}
      {sessions.isPending && <SessionsSkeleton />}

      {sessions.data && sessions.data.length === 0 && (
        <p className="rounded-lg border border-dashed p-8 text-center text-muted-foreground">
          No sessions are registered yet. A session shows up here when it runs <code className="font-mono">drtasks register</code>.
        </p>
      )}
      {sessions.data && sessions.data.length > 0 && (
        <ul aria-label="Sessions" className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {sessions.data.map((s) => (
            <SessionCard key={s.name} session={s} tasksById={tasksById} heldSince={heldSince.data ?? {}} pings={pings.data ?? {}} />
          ))}
        </ul>
      )}
    </main>
  );
}
