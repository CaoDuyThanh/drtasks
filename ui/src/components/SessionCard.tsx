import { ProviderLogo } from "@/components/ProviderLogo";
import { sessionProvider } from "@/lib/provider";
import { TriangleAlert } from "lucide-react";
import { RelativeTime } from "@/components/RelativeTime";
import { SessionChip } from "@/components/SessionChip";
import { LimitNote, StalledNote } from "@/components/WorkNotes";
import { TaskLink } from "@/components/TaskLink";
import type { Session, Task } from "@/lib/api";
import { accountBadge } from "@/lib/accounts";
import { isNotReceiving } from "@/lib/sessions";
import { cn } from "@/lib/utils";

const LINK = "rounded-sm font-mono text-xs underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring";

/** One session: who it is, its state, what it holds and since when, when it was last seen. `compact` is the side panel's version. */
/** A model or an effort: the value with the time it was set; `unknown` when never set; `stale` after 24 hours. */
function ValueText({ value, at, stale }: { value?: string | null; at?: string | null; stale?: boolean }) {
  if (!value) return <>unknown</>;
  return (
    <>
      {value}
      {stale ? " (stale)" : ""}
      {at && (
        <>
          {" "}
          <RelativeTime iso={at} />
        </>
      )}
    </>
  );
}

export function SessionCard({
  session,
  tasksById,
  heldSince,
  pings,
  compact = false,
}: {
  session: Session;
  tasksById: Map<string, Task>;
  heldSince: Record<string, string>;
  /** When each stalled item was pinged. */
  pings: Record<string, string>;
  compact?: boolean;
}) {
  const display = session.display_name && session.display_name !== session.name ? session.display_name : null;
  return (
    <li data-testid={`session-${session.name}`} className={cn("rounded-lg border bg-card", compact ? "space-y-1.5 p-2.5 text-sm" : "space-y-3 p-4")}>
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <span className="font-medium">{session.name}</span>
          <ProviderLogo provider={sessionProvider(session)} className="ml-2" />
          {display && (
            <span data-testid="display-name" className="ml-2 break-words text-sm text-muted-foreground">
              {display}
            </span>
          )}
          {accountBadge(session.account) ? (
            <span data-testid="session-account" className="ml-2 break-words text-xs text-muted-foreground">
              {accountBadge(session.account)}
            </span>
          ) : (
            <span data-testid="session-no-account" className="ml-2 break-words text-xs text-muted-foreground">
              no account (quota unknown)
            </span>
          )}
        </div>
        <SessionChip state={session.state} />
      </div>

      {compact ? (
        <p className="text-xs text-muted-foreground">{session.role}</p>
      ) : (
        <dl className="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-1 text-sm">
          <dt className="text-muted-foreground">Role</dt>
          <dd>{session.role}</dd>
          <dt className="text-muted-foreground">Project</dt>
          <dd>{session.project}</dd>
          <dt className="text-muted-foreground">Last seen</dt>
          <dd>
            <RelativeTime iso={session.last_seen} />
          </dd>
          <dt className="text-muted-foreground">Model</dt>
          <dd data-testid="session-model">
            <ValueText value={session.model} at={session.model_updated_at} stale={session.model_stale} />
          </dd>
          <dt className="text-muted-foreground">Effort</dt>
          <dd data-testid="session-effort">
            <ValueText value={session.effort} at={session.effort_updated_at} stale={session.effort_stale} />
          </dd>
          {session.codex_thread && (
            <>
              <dt className="text-muted-foreground">Codex</dt>
              <dd data-testid="codex-reachability" className="break-all">
                {session.codex_reachable ? "Reachable" : "Unreachable"}: thread {session.codex_thread}
              </dd>
            </>
          )}
        </dl>
      )}

      {session.held.length > 0 && (
        <ul aria-label="Holds" className="space-y-1">
          {session.held.map((id) => {
            const item = tasksById.get(id);
            const since = heldSince[id];
            return (
              <li key={id} className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5 text-sm">
                <TaskLink id={id} className={LINK}>
                  {id}
                </TaskLink>
                {item && <span className="min-w-0 break-words">{item.title}</span>}
                {since && <RelativeTime iso={since} prefix="since " className="text-xs text-muted-foreground" />}
              </li>
            );
          })}
        </ul>
      )}

      {session.state === "stalled" && (
        <p>
          <StalledNote pingedAt={session.held.map((id) => pings[id]).find(Boolean)} />
        </p>
      )}

      {session.state === "limited" && session.limited_until && <LimitNote until={session.limited_until} />}

      {session.state !== "stalled" && isNotReceiving(session.state) && (
        <p data-testid="not-receiving" className="flex items-start gap-1.5 text-xs text-status-blocked">
          <TriangleAlert aria-hidden="true" className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          Not listening: this session will not receive tasks
        </p>
      )}
    </li>
  );
}
