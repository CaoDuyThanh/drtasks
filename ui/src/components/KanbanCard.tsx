import { TriangleAlert, Pin, User } from "lucide-react";
import { AttachmentCount } from "@/components/AttachmentCount";
import { IssueLink } from "@/components/IssueLink";
import { KindIcon } from "@/components/KindIcon";
import { RelativeTime } from "@/components/RelativeTime";
import { DeliveryStateMarker, PausedMarker, StalledNote, WaitingForAnswerMarker, WaitingReasonMarker, BlockedQuestionMarker } from "@/components/WorkNotes";
import { TaskLink } from "@/components/TaskLink";
import type { Task } from "@/lib/api";
import { cn } from "@/lib/utils";
import { cardView } from "@/lib/card";
import { pts } from "@/lib/format";

/**
 * One work item on the board. The whole card is the link to the detail page (the title is the
 * link; its ::after covers the card), so it works with a mouse and with Tab and Enter. Read-only:
 * nothing on a card can be dragged or edited.
 */
export function KanbanCard({ item, pingedAt, match = null }: { item: Task; pingedAt?: string; match?: string | null }) {
  const view = cardView(item);
  return (
    <article
      data-cancelled={item.status === "cancelled" ? "true" : undefined}
      className={cn(
        "relative flex flex-col gap-1.5 rounded-md border bg-background p-2.5 text-sm shadow-sm transition-colors hover:bg-accent/40 focus-within:ring-2 focus-within:ring-ring",
        item.status === "cancelled" && "text-muted-foreground",
      )}
    >
      <div className="flex items-center gap-2 text-xs">
        <span data-testid="card-id" className="font-mono">
          {item.id}
        </span>
        <KindIcon kind={item.kind} />
        {view.priority !== null && (
          <span className="rounded border px-1 font-medium" title={`Priority ${view.priority}`}>
            {`P${view.priority}`}
          </span>
        )}
        <AttachmentCount item={item} className="ml-auto" />
        <span className={cn("tabular-nums text-muted-foreground", !item.attachments?.length && "ml-auto")}>
          {item.points === null ? "no points" : pts(item.points)}
        </span>
      </div>

      <TaskLink
        id={item.id}
        className="rounded-sm font-medium after:absolute after:inset-0 after:rounded-md focus-visible:outline-none"
      >
        <span className={cn("line-clamp-2 break-words", item.status === "cancelled" && "line-through")}>{item.title}</span>
      </TaskLink>

      {item.issue && <IssueLink item={item} className="relative z-10 w-fit max-w-full break-all text-xs text-muted-foreground" />}

      {match && (
        <p data-testid="search-match" className="line-clamp-3 break-words text-xs text-muted-foreground">
          {match}
        </p>
      )}

      {view.subLabel && (
        <span data-testid="sublabel" className="text-xs text-status-review">
          {view.subLabel}
        </span>
      )}

      {view.deliveryState && <DeliveryStateMarker state={view.deliveryState} />}
      {view.waitingForAnswer && <WaitingForAnswerMarker />}
      {view.blockedQuestion && <BlockedQuestionMarker />}
      {view.stalled && <StalledNote pingedAt={pingedAt} />}
      {view.pausedUntil && <PausedMarker until={view.pausedUntil} />}
      {view.waiting && <WaitingReasonMarker waiting={view.waiting} />}

      {view.progress && (
        // plain text on purpose: the note comes from an agent
        <p data-testid="progress-line" className="flex items-baseline gap-1.5 text-xs">
          <span className="sr-only">Latest progress:</span>
          <span className="min-w-0 flex-1 truncate">{view.progress.text}</span>
          <RelativeTime iso={view.progress.at} className="shrink-0 text-muted-foreground" />
        </p>
      )}

      {view.showBlockedFlag && (
        <span data-testid="blocked-flag" className="inline-flex items-center gap-1 text-xs font-medium text-status-blocked">
          <TriangleAlert aria-hidden="true" className="h-3.5 w-3.5" />
          {`Blocked by ${view.blockedBy.join(", ")}`}
        </span>
      )}

      {view.rounds > 0 && <span className="text-xs text-status-stalled">{`Sent back ${view.rounds}×`}</span>}

      {view.visibleTags.length > 0 && (
        <ul aria-label="Tags" className="flex flex-wrap gap-1">
          {view.visibleTags.map((tag) => (
            <li key={tag} className="rounded-full border bg-secondary px-2 py-0.5 text-xs text-secondary-foreground">
              {tag}
            </li>
          ))}
          {view.extraTags > 0 && (
            <li
              title={view.hiddenTags.join(", ")}
              className="relative z-10 rounded-full border px-2 py-0.5 text-xs text-muted-foreground"
            >
              {`+${view.extraTags}`}
            </li>
          )}
        </ul>
      )}

      {(item.agent || item.holder) && (
        <div className="flex flex-wrap gap-x-3 gap-y-0.5 text-xs text-muted-foreground">
          {item.agent && (
            <span className="inline-flex items-center gap-1">
              <Pin aria-hidden="true" className="h-3 w-3" />
              <span className="sr-only">Pinned to</span>
              <span>{item.agent}</span>
            </span>
          )}
          {item.holder && (
            <span className="inline-flex items-center gap-1">
              <User aria-hidden="true" className="h-3 w-3" />
              <span className="sr-only">Held by</span>
              <span>{item.holder}</span>
            </span>
          )}
        </div>
      )}
    </article>
  );
}
