import { ChevronLeft, ChevronRight } from "lucide-react";
import { useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { RoleWarnings } from "@/components/RoleWarnings";
import { SessionCard } from "@/components/SessionCard";
import { Button } from "@/components/ui/button";
import { ofProject, useSelectedProject } from "@/lib/project";
import { useSessionsData } from "@/lib/useSessions";

const KEY = "drtasks-sessions-panel";

/** Open on a wide screen and closed on a narrow one, until the person chooses (remembered). */
function initialOpen(): boolean {
  try {
    const stored = localStorage.getItem(KEY);
    if (stored === "open") return true;
    if (stored === "closed") return false;
  } catch {
    /* blocked storage: use the default */
  }
  try {
    return window.matchMedia?.("(min-width: 1024px)").matches ?? false;
  } catch {
    return false;
  }
}

/** A collapsible side panel with a compact list of the sessions, for the views that are not the sessions page. */
export function SessionsPanel() {
  const [open, setOpen] = useState(initialOpen);
  const project = useSelectedProject();
  const { sessions, tasks, heldSince, pings } = useSessionsData();
  const tasksById = useMemo(() => new Map((tasks.data ?? []).map((t) => [t.id, t])), [tasks.data]);
  // the panel follows the project chosen in the header, like the sessions page
  const shown = useMemo(() => (sessions.data ? ofProject(sessions.data, project) : undefined), [sessions.data, project]);
  const shownTasks = useMemo(() => (tasks.data ? ofProject(tasks.data, project) : undefined), [tasks.data, project]);
  const count = shown?.length;

  const toggle = () => {
    const next = !open;
    setOpen(next);
    try {
      localStorage.setItem(KEY, next ? "open" : "closed");
    } catch {
      /* the choice then only lasts for this page */
    }
  };

  return (
    <aside aria-label="Sessions" className={open ? "w-full shrink-0 border-t bg-card lg:sticky lg:top-0 lg:max-h-screen lg:w-80 lg:self-start lg:overflow-y-auto lg:border-l lg:border-t-0" : "shrink-0 border-t bg-card lg:self-start lg:border-l lg:border-t-0"}>
      <div className="flex items-center justify-between gap-2 px-3 py-2">
        {open && (
          <h2 className="text-sm font-semibold">
            Sessions {count !== undefined && <span className="font-normal text-muted-foreground">({count})</span>}
          </h2>
        )}
        <Button variant="ghost" size={open ? "icon" : "sm"} onClick={toggle} aria-expanded={open} aria-label={open ? "Hide sessions" : "Show sessions"} className="ml-auto">
          {open ? <ChevronRight aria-hidden="true" className="h-4 w-4" /> : <ChevronLeft aria-hidden="true" className="h-4 w-4" />}
          {/* the visible words are part of the accessible name ("Show sessions") */}
          {!open && <span className="text-xs">Sessions</span>}
        </Button>
        {!open && count !== undefined && (
          // the number is next to the button, not in it: the button's visible text stays inside its name
          <span data-testid="sessions-count" className="text-xs tabular-nums text-muted-foreground">
            {count}
          </span>
        )}
      </div>

      {open && (
        <div className="space-y-3 px-3 pb-4">
          {shown && shownTasks && <RoleWarnings tasks={shownTasks} sessions={shown} />}
          {sessions.isPending && <p className="text-sm text-muted-foreground">Loading…</p>}
          {sessions.isError && <p className="text-sm text-destructive">Cannot load the sessions.</p>}
          {shown && shown.length === 0 && (
            <p className="text-sm text-muted-foreground">{project ? "No session is registered in this project." : "No sessions are registered."}</p>
          )}
          {shown && shown.length > 0 && (
            <ul aria-label="Registered sessions" className="space-y-2">
              {shown.map((s) => (
                <SessionCard key={s.name} session={s} tasksById={tasksById} heldSince={heldSince.data ?? {}} pings={pings.data ?? {}} compact />
              ))}
            </ul>
          )}
          <Link to="/sessions" className="inline-block rounded-sm text-sm underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
            All sessions
          </Link>
        </div>
      )}
    </aside>
  );
}
