import { Hourglass, MessageCircleQuestion, TriangleAlert, UserCheck } from "lucide-react";
import { RelativeTime } from "@/components/RelativeTime";
import type { Waiting } from "@/lib/api";
import { limitedSentence, pausedSentence, waitingSentence } from "@/lib/limits";
import { formatAbsolute } from "@/lib/time";
import { useNow } from "@/lib/useNow";

/**
 * A picked item is "in progress" at once, but the person may not have confirmed branch and folder
 * in the chat yet. This is a calm reminder, not a status: an icon and text, no alarm colour.
 */
export function DeliveryStateMarker({ state }: { state: "queued" | "received" | "started" }) {
  const label = state === "queued" ? "Queued in the thread, not received yet"
    : state === "received" ? "Received, waiting for your confirmation" : "Started";
  return (
    <span data-testid="unconfirmed" className="inline-flex items-center gap-1 text-xs text-muted-foreground">
      <UserCheck aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />
      {label}
    </span>
  );
}

/**
 * The agent reported `BLOCKED: <question>` and waits for the architect's answer (`drtasks note`).
 * A marker of text and an icon, not a status: the item stays in progress.
 */
export function WaitingForAnswerMarker() {
  return (
    <span data-testid="waiting-for-answer" className="inline-flex items-center gap-1 text-xs font-medium text-status-blocked">
      <MessageCircleQuestion aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />
      Blocked, waiting for an answer
    </span>
  );
}

/**
 * An item the implementer handed in as blocked: its question is waiting for the reviewer's answer. It is in review,
 * not finished work, so the marker says it needs an answer.
 */
export function BlockedQuestionMarker() {
  return (
    <span data-testid="blocked-question" className="inline-flex items-center gap-1 text-xs font-medium text-status-blocked">
      <MessageCircleQuestion aria-hidden="true" className="h-3.5 w-3.5 shrink-0" />
      Blocked, needs an answer
    </span>
  );
}

/** A stalled item (or session): the server pinged it after a long silence and got no answer. */
export function StalledNote({ pingedAt }: { pingedAt?: string }) {
  return (
    <span data-testid="stalled-note" className="inline-flex items-start gap-1 text-xs text-status-stalled">
      <TriangleAlert aria-hidden="true" className="mt-px h-3.5 w-3.5 shrink-0" />
      {/* one flowing sentence: "No answer to the server's ping, sent 12 minutes ago" */}
      <span>
        No answer to the server&apos;s ping
        {pingedAt && <RelativeTime iso={pingedAt} prefix=", sent " />}
      </span>
    </span>
  );
}

/** The Claude usage limit of the session that works on the item: it is paused, not taken away. Plain text with an icon. */
export function PausedMarker({ until }: { until: string }) {
  const now = useNow(30_000);
  return (
    <span data-testid="paused-by-limit" className="inline-flex items-start gap-1 text-xs text-status-blocked">
      <Hourglass aria-hidden="true" className="mt-px h-3.5 w-3.5 shrink-0" />
      <time dateTime={until} title={formatAbsolute(until)}>
        {pausedSentence(until, now)}
      </time>
    </span>
  );
}

/** Why a queued item is not handed out: every session limited, nobody listening, a pin. Plain text with an icon. */
export function WaitingReasonMarker({ waiting }: { waiting: Waiting }) {
  const now = useNow(30_000);
  // a review that busy reviewers keep waiting is no alarm; only limits and a review nobody else can take are
  const alarm = ["limited", "pinned_limited", "only_implementer"].includes(waiting.reason);
  return (
    <span data-testid="waiting-reason" className={`inline-flex items-start gap-1 text-xs ${alarm ? "text-status-blocked" : "text-muted-foreground"}`}>
      <Hourglass aria-hidden="true" className="mt-px h-3.5 w-3.5 shrink-0" />
      <span>{waitingSentence(waiting, now)}</span>
    </span>
  );
}

/** A session that reached its usage limit: it is not listening on purpose. */
export function LimitNote({ until }: { until: string }) {
  const now = useNow(30_000);
  return (
    <p data-testid="limit-note" className="flex items-start gap-1.5 text-xs text-status-blocked">
      <Hourglass aria-hidden="true" className="mt-0.5 h-3.5 w-3.5 shrink-0" />
      <time dateTime={until} title={formatAbsolute(until)}>
        {limitedSentence(until, now)}
      </time>
    </p>
  );
}
