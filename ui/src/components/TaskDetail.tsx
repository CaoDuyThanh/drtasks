import { useQuery } from "@tanstack/react-query";
import { createElement, useId, useState, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { CostSection } from "@/components/CostSection";
import { IssueLink } from "@/components/IssueLink";
import { KindIcon } from "@/components/KindIcon";
import { LoadError } from "@/components/LoadError";
import { Markdown } from "@/components/Markdown";
import { PointsCell } from "@/components/PointsCell";
import { StatusBadge } from "@/components/StatusBadge";
import { TaskLink } from "@/components/TaskLink";
import { RelativeTime } from "@/components/RelativeTime";
import { DeliveryStateMarker, PausedMarker, StalledNote, WaitingForAnswerMarker, WaitingReasonMarker, BlockedQuestionMarker } from "@/components/WorkNotes";
import { cardView } from "@/lib/card";
import { Skeleton } from "@/components/ui/skeleton";
import { fetchPings, fetchSessions, fetchTaskDetail, fetchTasks, type Attachment, type Session, type Task, type TaskDetail as Detail, type TaskEvent } from "@/lib/api";
import { editValue, eventLabel, groupTimeline, parseEdit, type EditChange, type RoundOutcome } from "@/lib/events";
import { formatBytes, pts } from "@/lib/format";
import { formatAbsolute, relativeTime } from "@/lib/time";
import { isContainer } from "@/lib/tree";
import { useNow } from "@/lib/useNow";
import { cn } from "@/lib/utils";

type Heading = 1 | 2;

/** A section with a heading; it is only rendered when it has something to show. */
function Section({ title, level, children, className }: { title: string; level: number; children: ReactNode; className?: string }) {
  const id = useId();
  return (
    <section aria-labelledby={id} className={cn("space-y-3", className)}>
      {createElement(`h${level}`, { id, className: "text-sm font-semibold uppercase tracking-wide text-muted-foreground" }, title)}
      {children}
    </section>
  );
}

/** Pairs of label and value; a pair without a value is left out. */
function Facts({ rows }: { rows: [string, ReactNode | null | undefined | false][] }) {
  return (
    <dl className="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-1.5 text-sm">
      {rows
        .filter(([, value]) => value !== null && value !== undefined && value !== false && value !== "")
        .map(([label, value]) => (
          <FactRow key={label} label={label}>
            {value}
          </FactRow>
        ))}
    </dl>
  );
}

function FactRow({ label, children }: { label: string; children: ReactNode }) {
  return (
    <>
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="min-w-0 break-words">{children}</dd>
    </>
  );
}

const hasFacts = (values: unknown[]) => values.some((v) => v !== null && v !== undefined && v !== "" && v !== false);

/** A work item's own points, or a container's progress. */
function PointsLabel({ item }: { item: Task }) {
  if (isContainer(item)) return <PointsCell item={item} />;
  return item.points === null ? <span className="text-muted-foreground">no points</span> : <span className="tabular-nums">{pts(item.points)}</span>;
}

function ancestorsOf(task: Task, byId: Map<string, Task>): { id: string; title?: string }[] {
  const chain: { id: string; title?: string }[] = [];
  const seen = new Set([task.id]);
  for (let id = task.parent; id && !seen.has(id); ) {
    seen.add(id);
    const parent = byId.get(id);
    chain.unshift({ id, title: parent?.title });
    id = parent?.parent ?? null;
  }
  return chain;
}

function RelatedList({ label, ids, byId }: { label: string; ids: string[]; byId: Map<string, Task> }) {
  return (
    <ul aria-label={label} className="space-y-1.5">
      {ids.map((id) => {
        const t = byId.get(id);
        return (
          <li key={id} className="flex flex-wrap items-center gap-x-3 gap-y-1 text-sm">
            <TaskLink id={id} className="rounded-sm font-mono text-xs underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
              {id}
            </TaskLink>
            {t && (
              <>
                <span className="min-w-0 break-words">{t.title}</span>
                <StatusBadge status={t.status} />
                <PointsLabel item={t} />
              </>
            )}
          </li>
        );
      })}
    </ul>
  );
}

const OUTCOME: Record<RoundOutcome, { text: string; className: string }> = {
  rejected: { text: "Sent back", className: "text-status-stalled" },
  approved: { text: "Passed", className: "text-status-done" },
  open: { text: "Waiting for the review", className: "text-status-review" },
};

/** What became of a note: delivered (to its recipient's open connection, or its next one), still queued, or dropped. */
function NoteDelivery({ event, now }: { event: TaskEvent; now: number }) {
  if (event.delivery === "delivered") {
    return (
      <span data-testid="note-delivery" className="text-xs text-status-done">
        {"Delivered "}
        {event.delivered_at ? relativeTime(event.delivered_at, now) : ""}
      </span>
    );
  }
  if (event.delivery === "dropped") {
    return (
      <span data-testid="note-delivery" className="text-xs text-muted-foreground">
        Dropped: the item was cancelled or reassigned before it was delivered
      </span>
    );
  }
  return (
    <span data-testid="note-delivery" className="text-xs text-status-blocked">
      Queued: not delivered yet
    </span>
  );
}

/** A title is free text and is quoted; ids, roles, numbers and "none" are not. */
const shown = (c: EditChange, value: unknown) => (c.field === "title" && typeof value === "string" && value !== "" ? `"${value}"` : editValue(value));

/** What one `edit` changed: the old and the new value of a short field, a collapsed "Previous version" for a long text. */
function EditedChanges({ changes, attachments }: { changes: EditChange[]; attachments: Attachment[] }) {
  return (
    <ul aria-label="Changed fields" className="space-y-1.5 text-sm">
      {changes.map((c) =>
        c.text ? (
          <li key={c.field} data-field={c.field} className="space-y-1">
            <span>{`${c.label} changed`}</span>
            <details className="rounded-md border bg-card px-3 py-2">
              <summary className="cursor-pointer text-xs font-medium text-muted-foreground">
                Previous version<span className="sr-only">{` of the ${c.label.toLowerCase()}`}</span>
              </summary>
              <div className="mt-2">{editValue(c.old) === "none" ? <p className="text-muted-foreground">It was empty.</p> : <Markdown attachments={attachments}>{editValue(c.old)}</Markdown>}</div>
            </details>
          </li>
        ) : (
          <li key={c.field} data-field={c.field} className="break-words">
            {`${c.label} changed from ${shown(c, c.old)} to ${shown(c, c.new)}`}
          </li>
        ),
      )}
    </ul>
  );
}

function EventRow({ event, now, attachments }: { event: TaskEvent; now: number; attachments: Attachment[] }) {
  if (event.kind === "edited") {
    const changes = parseEdit(event);
    return (
      <li data-kind="edited" className="space-y-1 border-l-2 pl-3">
        <div className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 text-sm">
          <span className="font-medium">{eventLabel(event.kind, event.text)}</span>
          <span className="text-muted-foreground">{`by ${event.session ?? "the person"}`}</span>
          <time dateTime={event.at} className="flex gap-2 text-xs text-muted-foreground">
            <span>{relativeTime(event.at, now)}</span>
            <span className="tabular-nums">{formatAbsolute(event.at)}</span>
          </time>
        </div>
        {changes && changes.length > 0 ? <EditedChanges changes={changes} attachments={attachments} /> : event.text && <p className="whitespace-pre-wrap break-words text-sm">{event.text}</p>}
      </li>
    );
  }
  if (event.kind === "note") {
    return (
      <li data-kind="note" className="space-y-1 border-l-2 pl-3">
        <div className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 text-sm">
          <span className="font-medium">{eventLabel(event.kind)}</span>
          <span className="text-muted-foreground">{`From ${event.session ?? "architect"}${event.to ? ` to ${event.to}` : ""}`}</span>
          <time dateTime={event.at} className="flex gap-2 text-xs text-muted-foreground">
            <span>{relativeTime(event.at, now)}</span>
            <span className="tabular-nums">{formatAbsolute(event.at)}</span>
          </time>
        </div>
        <NoteDelivery event={event} now={now} />
        {event.text && <Markdown attachments={attachments}>{event.text}</Markdown>}
      </li>
    );
  }
  return (
    <li data-kind={event.kind} className="space-y-1 border-l-2 pl-3">
      <div className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 text-sm">
        <span className="font-medium">{eventLabel(event.kind, event.text)}</span>
        {event.session && <span className="text-muted-foreground">{event.session}</span>}
        <time dateTime={event.at} className="flex gap-2 text-xs text-muted-foreground">
          <span>{relativeTime(event.at, now)}</span>
          <span className="tabular-nums">{formatAbsolute(event.at)}</span>
        </time>
      </div>
      {event.text && event.kind !== "attached" && event.kind !== "removed" && event.kind !== "rated" && <Markdown attachments={attachments}>{event.text}</Markdown>}
      {event.text && (event.kind === "attached" || event.kind === "removed") && <p className="break-words text-sm">{event.text}</p>}
    </li>
  );
}

function Timeline({ events, now, level, attachments }: { events: TaskEvent[]; now: number; level: number; attachments: Attachment[] }) {
  const items = groupTimeline(events);
  return (
    <Section title="Timeline" level={level}>
      <ol aria-label="Timeline" className="space-y-3">
        {items.map((item, i) =>
          item.type === "event" ? (
            <EventRow key={i} event={item.event} now={now} attachments={attachments} />
          ) : (
            <li key={i}>
              <div role="group" aria-label={`Review round ${item.round}`} className="space-y-3 rounded-lg border bg-card p-3">
                <div className="flex flex-wrap items-baseline justify-between gap-2">
                  <span className="text-sm font-semibold">{`Review round ${item.round}`}</span>
                  <span className={cn("text-xs font-medium", OUTCOME[item.outcome].className)}>{OUTCOME[item.outcome].text}</span>
                </div>
                <ol className="space-y-3">
                  {item.events.map((event, j) => (
                    <EventRow key={j} event={event} now={now} attachments={attachments} />
                  ))}
                </ol>
              </div>
            </li>
          ),
        )}
      </ol>
    </Section>
  );
}

/** The files of an item: an image as a thumbnail that opens the full image in a new tab, any other file as a download link with its name, size and type. */
function AttachmentList({ attachments }: { attachments: Attachment[] }) {
  return (
    <ul aria-label="Attachments" className="flex flex-wrap gap-3">
      {attachments.map((a) => (
        <AttachmentItem key={a.id} a={a} />
      ))}
    </ul>
  );
}

function AttachmentItem({ a }: { a: Attachment }) {
  const [broken, setBroken] = useState(false);
  const address = `/ui/files/${a.id}`;
  const link = "rounded-sm underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring";
  const meta = (
    <span className="text-xs text-muted-foreground">
      {`${formatBytes(a.size)} · ${a.mime}${a.by ? ` · ${a.by}` : ""}`}
    </span>
  );
  if (a.kind === "image" && !broken) {
    return (
      <li className="flex max-w-[12rem] flex-col gap-1 rounded-lg border bg-card p-2 text-sm">
        <a href={address} target="_blank" rel="noopener noreferrer" className="rounded-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
          <img src={address} alt={a.name} loading="lazy" onError={() => setBroken(true)} className="h-24 w-full rounded border object-contain" />
        </a>
        <span className="break-all">{a.name}</span>
        {meta}
      </li>
    );
  }
  return (
    <li className="flex max-w-[16rem] flex-col gap-1 rounded-lg border bg-card p-2 text-sm">
      {a.kind === "image" ? (
        <a href={address} target="_blank" rel="noopener noreferrer" className={cn(link, "break-all")}>
          {a.name}
        </a>
      ) : (
        <a href={address} download={a.name} className={cn(link, "break-all")}>
          {a.name}
        </a>
      )}
      {meta}
    </li>
  );
}

function DetailView({ detail, all, sessions, pings, level }: { detail: Detail; all: Task[] | undefined; sessions: Session[]; pings: Record<string, string>; level: Heading }) {
  const { task: t, events, children } = detail;
  const now = useNow();
  const byId = new Map((all ?? []).map((x) => [x.id, x]));
  const allItems = [t, ...(all ?? [])];
  const chain = ancestorsOf(t, byId);
  const sectionLevel = level + 1;
  const cancelledDeps = t.blocked_by.filter((id) => byId.get(id)?.status === "cancelled");
  const hasRelations = children.length > 0 || t.depends_on.length > 0 || t.blocked_by.length > 0 || !!t.found_in;
  const hasRouting = hasFacts([t.assignee_role, t.owner_role, t.created_by, t.agent, t.priority !== 0, t.reviewer_role, t.reviewer_agent]);
  const view = cardView(t);
  const attachments = t.attachments ?? [];
  const deliveryState = view.deliveryState;
  const confirmation = deliveryState === "started" ? "started"
    : deliveryState === "received" ? "received, waiting for your confirmation"
      : deliveryState === "queued" ? "queued in the thread, not received yet" : null;
  const hasHolder = hasFacts([t.holder, t.worker, t.branch, t.folder, t.reviewer, t.review_branch, t.review_folder, deliveryState, t.last_progress]);

  return (
    <article className="space-y-6">
      {chain.length > 0 && (
        <nav aria-label="Parent chain">
          <ol className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sm text-muted-foreground">
            {chain.map((a) => (
              <li key={a.id} className="after:ml-2 after:content-['/']">
                <TaskLink id={a.id} className="rounded-sm underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                  {a.title ? `${a.id} ${a.title}` : a.id}
                </TaskLink>
              </li>
            ))}
            <li aria-current="page" className="font-mono">
              {t.id}
            </li>
          </ol>
        </nav>
      )}

      <header data-testid="detail-header" className="space-y-3">
        <div className="flex flex-wrap items-center gap-3">
          <span className="font-mono text-sm">{t.id}</span>
          <KindIcon kind={t.kind} />
          <StatusBadge status={t.status} />
          <PointsLabel item={t} />
          {view.deliveryState && <DeliveryStateMarker state={view.deliveryState} />}
          {view.waitingForAnswer && <WaitingForAnswerMarker />}
          {view.blockedQuestion && <BlockedQuestionMarker />}
          {view.stalled && <StalledNote pingedAt={pings[t.id]} />}
          {view.pausedUntil && <PausedMarker until={view.pausedUntil} />}
          {view.waiting && <WaitingReasonMarker waiting={view.waiting} />}
        </div>
        {createElement(`h${level}`, { className: "break-words text-xl font-semibold tracking-tight" }, t.title)}
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2 text-sm text-muted-foreground">
          <span className="inline-flex items-center gap-1">
            <span className="sr-only">Project</span>
            <span>{t.project}</span>
          </span>
          {t.issue && (
            <span className="inline-flex items-center gap-1">
              <span className="sr-only">Issue</span>
              <IssueLink item={t} className="text-foreground" />
            </span>
          )}
          {t.edited_at && (
            <span data-testid="edited-marker" className="text-xs">
              <RelativeTime iso={t.edited_at} prefix="Edited " />
            </span>
          )}
          {t.tags.length > 0 && (
            <ul aria-label="Tags" className="flex flex-wrap gap-1">
              {t.tags.map((tag) => (
                <li key={tag} className="rounded-full border bg-secondary px-2 py-0.5 text-xs text-secondary-foreground">
                  {tag}
                </li>
              ))}
            </ul>
          )}
        </div>
      </header>

      {t.status === "cancelled" && (t.cancel_reason?.trim() || t.cancelled_at) && (
        <Section title="Cancelled" level={sectionLevel}>
          {t.cancelled_at && (
            <p className="flex flex-wrap gap-x-2 text-sm text-muted-foreground">
              <span>{`Dropped ${relativeTime(t.cancelled_at, now)}`}</span>
              <time dateTime={t.cancelled_at} className="tabular-nums">
                {formatAbsolute(t.cancelled_at)}
              </time>
              <span>It cannot be reopened.</span>
            </p>
          )}
          {t.cancel_reason?.trim() && <Markdown attachments={attachments}>{t.cancel_reason}</Markdown>}
        </Section>
      )}

      {t.description?.trim() && (
        <Section title="Description" level={sectionLevel}>
          <Markdown attachments={attachments}>{t.description}</Markdown>
        </Section>
      )}
      {t.acceptance?.trim() && (
        <Section title="Acceptance criteria" level={sectionLevel}>
          <Markdown attachments={attachments}>{t.acceptance}</Markdown>
        </Section>
      )}
      {(t.rating != null || (isContainer(t) && t.rating_count != null)) && (
        <Section title="Rating" level={sectionLevel}>
          <p className="text-sm font-medium tabular-nums">
            {t.rating == null ? "No rated tasks or bugs yet" : `${Number.isInteger(t.rating) ? t.rating.toFixed(0) : t.rating.toFixed(1)}/10`}
          </p>
          {isContainer(t) && <p className="text-sm text-muted-foreground">{`Based on ${t.rating_count ?? 0} rated tasks and bugs`}</p>}
          {t.rating_comment && <p className="whitespace-pre-wrap break-words text-sm">{t.rating_comment}</p>}
        </Section>
      )}
      {attachments.length > 0 && (
        <Section title="Attachments" level={sectionLevel}>
          <AttachmentList attachments={attachments} />
        </Section>
      )}

      <Section title="Cost" level={sectionLevel}>
        <CostSection task={t} now={now} sessions={sessions} allItems={allItems} />
      </Section>

      {hasRelations && (
        <Section title="Relations" level={sectionLevel}>
          {children.length > 0 && (
            <div className="space-y-1.5">
              <h3 className="text-xs font-medium text-muted-foreground">Children</h3>
              <RelatedList label="Children" ids={children} byId={byId} />
            </div>
          )}
          {t.depends_on.length > 0 && (
            <div className="space-y-1.5">
              <h3 className="text-xs font-medium text-muted-foreground">Depends on</h3>
              <RelatedList label="Depends on" ids={t.depends_on} byId={byId} />
            </div>
          )}
          {t.blocked_by.length > 0 && (
            <div className="space-y-1.5">
              <h3 className="text-xs font-medium text-status-blocked">Blocked by (not done yet)</h3>
              <RelatedList label="Blocked by" ids={t.blocked_by} byId={byId} />
              {cancelledDeps.map((id) => (
                <p key={id} className="text-sm text-status-blocked">
                  {`Dependency ${id} was cancelled: this item stays blocked until the dependency is removed.`}
                </p>
              ))}
            </div>
          )}
          {t.found_in && (
            <p className="text-sm">
              Found in{" "}
              <TaskLink id={t.found_in} className="font-mono text-xs underline underline-offset-2">
                {t.found_in}
              </TaskLink>
            </p>
          )}
        </Section>
      )}

      {hasRouting && (
        <Section title="Routing" level={sectionLevel}>
          <Facts
            rows={[
              ["Assignee role", t.assignee_role],
              ["Owner", t.owner_role && (t.owner_from ? `${t.owner_role} (from ${t.owner_from})` : t.owner_role)],
              ["Created by", t.created_by],
              ["Pinned to", t.agent],
              ["Priority", t.priority !== 0 && String(t.priority)],
              ["Reviewer role", t.reviewer_role],
              ["Review pinned to", t.reviewer_agent],
            ]}
          />
        </Section>
      )}

      {hasHolder && (
        <Section title="Holder" level={sectionLevel}>
          <Facts
            rows={[
              ["Held by", t.holder],
              ["Delivery", confirmation],
              ["Last heard", t.holder && t.holder_seen_at && relativeTime(t.holder_seen_at, now)],
              ["Worked by", t.worker && t.worker !== t.holder ? t.worker : null],
              [
                "Last progress",
                t.last_progress && (
                  <div className="space-y-1">
                    <Markdown attachments={attachments}>{t.last_progress.note}</Markdown>
                    <RelativeTime iso={t.last_progress.at} className="text-xs text-muted-foreground" />
                  </div>
                ),
              ],
              ["Branch", t.branch],
              ["Folder", t.folder],
              ["Reviewer", t.reviewer],
              ["Review branch", t.review_branch],
              ["Review folder", t.review_folder],
            ]}
          />
        </Section>
      )}

      {events.length > 0 && <Timeline events={events} now={now} level={sectionLevel} attachments={attachments} />}
    </article>
  );
}

function DetailSkeleton() {
  return (
    <div data-testid="detail-skeleton" role="group" aria-busy="true" aria-label="Loading the task" className="space-y-4">
      <Skeleton className="h-5 w-40" />
      <Skeleton className="h-8 w-3/4" />
      <Skeleton className="h-24 w-full" />
      <Skeleton className="h-24 w-full" />
    </div>
  );
}

/**
 * The detail of one item: header, description, acceptance criteria, relations, routing, holder and
 * the history. Read-only; refetched when the change stream fires. `headingLevel` is 1 on its own
 * page and 2 inside the drawer.
 */
export function TaskDetail({ id, headingLevel = 1 }: { id: string; headingLevel?: Heading }) {
  const detail = useQuery({ queryKey: ["task", id], queryFn: ({ signal }) => fetchTaskDetail(id, signal) });
  // The full list gives the titles and statuses of the parents, children and dependencies; it is
  // the same query the backlog and the board use, so it is usually already there.
  const all = useQuery({ queryKey: ["tasks"], queryFn: ({ signal }) => fetchTasks(signal) });
  const sessions = useQuery({ queryKey: ["sessions"], queryFn: ({ signal }) => fetchSessions(signal) });
  const pings = useQuery({ queryKey: ["pings"], queryFn: ({ signal }) => fetchPings(signal) });

  if (detail.isError) return <LoadError hasData={!!detail.data} onRetry={() => void detail.refetch()} />;
  if (detail.isPending) return <DetailSkeleton />;
  if (detail.data === null) {
    return (
      <div role="alert" className="space-y-2 rounded-lg border p-4">
        <p className="font-medium">{`Task ${id} was not found.`}</p>
        <p className="text-sm text-muted-foreground">
          It may have been written wrong in a link. <Link to="/backlog" className="underline underline-offset-2">Back to the backlog</Link>
        </p>
      </div>
    );
  }
  return <DetailView detail={detail.data} all={all.data} sessions={sessions.data ?? []} pings={pings.data ?? {}} level={headingLevel} />;
}
