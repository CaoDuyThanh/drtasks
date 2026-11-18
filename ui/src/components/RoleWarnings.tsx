import { TriangleAlert } from "lucide-react";
import type { Session, Task } from "@/lib/api";
import { rolesWithoutSession } from "@/lib/sessions";

/** The roles that have queued work and no registered session. Nothing is shown when there are none. */
export function RoleWarnings({ tasks, sessions }: { tasks: Task[]; sessions: Session[] }) {
  const missing = rolesWithoutSession(tasks, sessions);
  if (missing.length === 0) return null;
  // A session only gets the items of its own project, so with several projects the line says which.
  const severalProjects = new Set(tasks.map((t) => t.project)).size > 1;
  return (
    <section aria-label="Roles without a session" className="rounded-lg border border-status-blocked/40 bg-status-blocked/10 p-3 text-sm text-status-blocked">
      <ul className="space-y-1">
        {missing.map((m) => (
          <li key={`${m.project}/${m.role}`} className="flex items-start gap-2">
            <TriangleAlert aria-hidden="true" className="mt-0.5 h-4 w-4 shrink-0" />
            {`${m.count} ${m.count === 1 ? "item waits" : "items wait"} for role ${m.role}${severalProjects ? ` in project ${m.project}` : ""}, no session registered`}
          </li>
        ))}
      </ul>
    </section>
  );
}
