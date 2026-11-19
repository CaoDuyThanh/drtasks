import { useQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { Link, useSearchParams } from "react-router-dom";
import { LoadError } from "@/components/LoadError";
import { RelativeTime } from "@/components/RelativeTime";
import { SessionChip } from "@/components/SessionChip";
import { TokensSection } from "@/components/TokensSection";
import { TaskLink } from "@/components/TaskLink";
import { Skeleton } from "@/components/ui/skeleton";
import { fetchDashboard, type DashboardData } from "@/lib/api";
import { attentionTotal, formatAge, limitedReasonText, reviewReasonText, statusRows } from "@/lib/dashboard";
import { EMPTY_FILTERS, filtersToParams } from "@/lib/filters";
import { useProjectSelection } from "@/lib/project";
import { rangeFrom } from "@/lib/tokens";
import type { StatusGroup } from "@/lib/status";
import { cn } from "@/lib/utils";

/** The bar colours, written out in full so the build keeps them (`bg-status-<group>` is not built from parts). */
const BAR: Record<StatusGroup, string> = {
  todo: "bg-status-todo",
  blocked: "bg-status-blocked",
  active: "bg-status-active",
  review: "bg-status-review",
  stalled: "bg-status-stalled",
  done: "bg-status-done",
  cancelled: "bg-status-cancelled",
};

/** The first line of a history text, cut short: the full text is in the item. */
function firstLine(text: string | null): string | null {
  if (!text) return null;
  const line = text.split("\n").find((l) => l.trim() !== "")?.trim() ?? "";
  return line.length > 140 ? `${line.slice(0, 139)}…` : line;
}

function Section({ id, title, children, className }: { id: string; title: string; children: ReactNode; className?: string }) {
  return (
    <section aria-labelledby={id} className={cn("min-w-0 rounded-lg border bg-card p-4 text-card-foreground", className)}>
      <h2 id={id} className="mb-3 text-base font-semibold tracking-tight">
        {title}
      </h2>
      {children}
    </section>
  );
}

function WorkByStatus({ counts, project }: { counts: DashboardData["status_counts"]; project: string | undefined }) {
  return (
    <Section id="dash-status" title="Work by status">
      <ul aria-label="Work items by status" className="space-y-2">
        {statusRows(counts).map((row) => {
          const Icon = row.icon;
          const search = `?${filtersToParams({ ...EMPTY_FILTERS, project: project ?? "", status: row.key }).toString()}`;
          return (
            <li key={row.key}>
              <Link
                to={{ pathname: "/", search }}
                className="grid grid-cols-[minmax(7rem,auto)_1fr_2.5rem] items-center gap-3 rounded-md px-1 py-1 text-sm hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                <span className="flex items-center gap-1.5">
                  <Icon aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />
                  {row.label}
                </span>
                <span aria-hidden="true" className="block h-2.5 overflow-hidden rounded-full bg-secondary">
                  <span className={cn("block h-full rounded-full", BAR[row.group])} style={{ width: `${row.width}%` }} />
                </span>
                <span className="text-right font-semibold tabular-nums">{row.count}</span>
              </Link>
            </li>
          );
        })}
      </ul>
    </Section>
  );
}

function AttentionGroup({ title, empty, children, count }: { title: string; empty: string; count: number; children: ReactNode }) {
  return (
    <div>
      <h3 className="mb-1 mt-3 text-sm font-medium">
        {title} <span className="tabular-nums text-muted-foreground">({count})</span>
      </h3>
      {count === 0 ? <p className="text-sm text-muted-foreground">{empty}</p> : <ul className="space-y-1 text-sm">{children}</ul>}
    </div>
  );
}

function NeedsAttention({ attention }: { attention: DashboardData["attention"] }) {
  const total = attentionTotal(attention);
  return (
    <Section id="dash-attention" title={`Needs attention (${total})`}>
      {total === 0 && <p className="text-sm text-muted-foreground">Nothing needs attention right now.</p>}
      <AttentionGroup title="Reviews waiting" empty="No review waits." count={attention.reviews_waiting.length}>
        {attention.reviews_waiting.map((r) => (
          <li key={r.id}>
            <TaskLink id={r.id}>{r.id}</TaskLink> {r.title}
            <span className="text-muted-foreground">
              {" "}
              — {reviewReasonText(r.reason)}
              {formatAge(r.age_secs) && `, for ${formatAge(r.age_secs)}`}
            </span>
          </li>
        ))}
      </AttentionGroup>
      <AttentionGroup title="Blocked" empty="Nothing is blocked." count={attention.blocked.length}>
        {attention.blocked.map((b) => (
          <li key={b.id}>
            <TaskLink id={b.id}>{b.id}</TaskLink> {b.title}
            <span className="text-muted-foreground">{b.blocked_by.length ? ` — waits for ${b.blocked_by.join(", ")}` : ""}</span>
          </li>
        ))}
      </AttentionGroup>
      <AttentionGroup title="Stalled" empty="Nothing is stalled." count={attention.stalled.length}>
        {attention.stalled.map((s) => (
          <li key={s.id}>
            <TaskLink id={s.id}>{s.id}</TaskLink> {s.title}
            <span className="text-muted-foreground">
              {" "}
              — held by {s.holder ?? "nobody"}, no answer to the server's ping
              {formatAge(s.age_secs) && `, last seen ${formatAge(s.age_secs)} ago`}
            </span>
          </li>
        ))}
      </AttentionGroup>
      <AttentionGroup title="Waiting on a limited agent" empty="Nothing waits on a limited agent." count={attention.limited.length}>
        {attention.limited.map((l) => (
          <li key={l.id}>
            <TaskLink id={l.id}>{l.id}</TaskLink> {l.title}
            <span className="text-muted-foreground"> — {limitedReasonText(l.reason)}</span>
          </li>
        ))}
      </AttentionGroup>
    </Section>
  );
}

function Agents({ agents, project }: { agents: DashboardData["agents"]; project: string | undefined }) {
  return (
    <Section id="dash-agents" title="Agents">
      {agents.length === 0 ? (
        <p className="text-sm text-muted-foreground">{project ? "No session is registered in this project." : "No session is registered yet."}</p>
      ) : (
        <ul aria-label="Agents" className="divide-y">
          {agents.map((a) => (
            <li key={a.name} data-testid={`agent-${a.name}`} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2 text-sm">
              <span className="font-medium">{a.display_name || a.name}</span>
              <span className="text-muted-foreground">{a.role}</span>
              {!project && <span className="text-muted-foreground">{a.project}</span>}
              <SessionChip state={a.state} />
              <span className="min-w-0 basis-full text-muted-foreground">
                {a.holds.length === 0 ? (
                  "Holds nothing."
                ) : (
                  <>
                    Holds{" "}
                    {a.holds.map((h, i) => (
                      <span key={h.id}>
                        {i > 0 && ", "}
                        <TaskLink id={h.id}>{h.id}</TaskLink> {h.title}
                      </span>
                    ))}
                  </>
                )}
              </span>
            </li>
          ))}
        </ul>
      )}
    </Section>
  );
}

function RecentActivity({ events }: { events: DashboardData["activity"] }) {
  return (
    <Section id="dash-activity" title="Recent activity">
      {events.length === 0 ? (
        <p className="text-sm text-muted-foreground">Nothing has happened yet.</p>
      ) : (
        <ol aria-label="Recent activity" className="space-y-2 text-sm">
          {events.map((e, i) => (
            <li key={`${e.at}-${e.task}-${e.kind}-${i}`} className="min-w-0">
              <RelativeTime iso={e.at} className="text-muted-foreground" />{" "}
              <TaskLink id={e.task}>{e.task}</TaskLink> {e.title}: <span className="font-medium">{e.kind}</span>
              {e.session && <span className="text-muted-foreground"> by {e.session}</span>}
              {firstLine(e.text) && <span className="block truncate text-muted-foreground">{firstLine(e.text)}</span>}
            </li>
          ))}
        </ol>
      )}
    </Section>
  );
}

function DashboardSkeleton() {
  return (
    <div role="group" aria-busy="true" aria-label="Loading the dashboard" className="grid gap-6 lg:grid-cols-2">
      {[0, 1, 2, 3].map((i) => (
        <Skeleton key={i} className="h-48 w-full" />
      ))}
    </div>
  );
}

/**
 * `/dashboard`: work by status, what needs attention, the agents and the recent activity, for one
 * project (`?project=`) or all of them. Read-only; the data is refetched when the change stream says
 * something changed, like every other page.
 */
export function Dashboard() {
  const { project } = useProjectSelection();
  const [params, setParams] = useSearchParams();
  const days = rangeFrom(params.get("days"));
  const query = useQuery({
    queryKey: ["dashboard", project ?? null, days],
    queryFn: ({ signal }) => fetchDashboard(project, days, signal),
  });
  const data = query.data;

  return (
    <main className="container min-w-0 space-y-4 py-6">
      <h1 className="text-xl font-semibold tracking-tight">Dashboard</h1>
      <p className="text-sm text-muted-foreground">{project ? `Project ${project}` : "All projects"}</p>

      {query.isError && <LoadError hasData={!!data} onRetry={() => void query.refetch()} />}
      {query.isPending && <DashboardSkeleton />}

      {data && (
        <div className="grid gap-6 lg:grid-cols-2">
          {data.tokens && (
            <TokensSection
              tokens={data.tokens}
              days={days}
              onRange={(d) =>
                setParams((prev) => {
                  const next = new URLSearchParams(prev);
                  next.set("days", String(d));
                  return next;
                })
              }
            />
          )}
          <WorkByStatus counts={data.status_counts} project={project} />
          <NeedsAttention attention={data.attention} />
          <Agents agents={data.agents} project={project} />
          <RecentActivity events={data.activity} />
        </div>
      )}
    </main>
  );
}
