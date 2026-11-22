import type { Task, Waiting } from "@/lib/api";
import { columnKeyOf, isWorkItem } from "@/lib/board";
import { statusInfo } from "@/lib/status";

/** A card shows this many tags and "+n" for the rest. */
export const MAX_TAGS = 3;

/** The progress note on a card is cut to this many characters. */
export const MAX_PROGRESS_CHARS = 200;

/** Statuses whose own column already says (or hides) that the item is waiting for a dependency. */
const NOT_RUNNING = ["backlog", "todo", "blocked", "done", "cancelled"];

/** An agent is working on these (the item is in progress, or the review is being carried out). A container is never confirmed: its status is only computed from its children. */
const WORKING = ["in_progress", "reviewing"];
const DELIVERED = ["in_progress", "reviewing", "stalled"];

/** Items for which the latest progress note is still news. */
const REPORTING = ["in_progress", "reviewing", "stalled"];

export interface CardView {
  visibleTags: string[];
  hiddenTags: string[];
  extraTags: number;
  /** For the cards that share a column with other statuses: what the item is really doing. */
  subLabel: string | null;
  /** How often a review sent the item back (`review_rounds` of the task); shown only above zero. */
  rounds: number;
  /** The priority, only when it is not the default 0. */
  priority: number | null;
  /** The items it still waits for (a running item can have them when a dependency was reopened). */
  blockedBy: string[];
  showBlockedFlag: boolean;
  /** A picked item is in progress at once; this says the person has not confirmed branch and folder yet. */
  unconfirmed: boolean;
  /** Delivery acknowledgement and the person's branch/folder confirmation. */
  deliveryState: "queued" | "received" | "started" | null;
  /** The agent's latest `drtasks progress` note on one line of plain text, with when it was reported. */
  progress: { text: string; at: string } | null;
  /** In progress for long, pinged by the server, and no answer. */
  stalled: boolean;
  /** While the holder's Claude usage limit lasts: when it ends (UTC ISO). The item stays in progress. */
  pausedUntil: string | null;
  /** Why a queued item is not handed out (limited sessions, nobody listening, a pin); only for a to do or waiting-for-review item. */
  waiting: Waiting | null;
  /** The agent's last progress note starts with `BLOCKED`: it asked a question and waits for the answer (`drtasks note`). Text only, not a status. */
  waitingForAnswer: boolean;
  /** The implementer handed the item in as blocked: its question is the feedback and it needs an answer (not a review). */
  blockedQuestion: boolean;
}

/** One line of plain text: every run of white space (also line breaks) becomes one space; markdown is left as it is. */
function oneLine(note: string): string {
  const text = note.replace(/\s+/g, " ").trim();
  return text.length > MAX_PROGRESS_CHARS ? `${text.slice(0, MAX_PROGRESS_CHARS - 1)}…` : text;
}

export function cardView(t: Task): CardView {
  let subLabel: string | null = null;
  if (columnKeyOf(t.status) === "other") subLabel = t.status;
  else if (t.status === "reviewing") subLabel = statusInfo(t.status).label;
  const note = t.last_progress?.note ? oneLine(t.last_progress.note) : "";
  return {
    visibleTags: t.tags.slice(0, MAX_TAGS),
    hiddenTags: t.tags.slice(MAX_TAGS),
    extraTags: Math.max(0, t.tags.length - MAX_TAGS),
    subLabel,
    rounds: t.review_rounds ?? 0, // an older server does not send it
    priority: t.priority === 0 ? null : t.priority,
    blockedBy: t.blocked_by,
    showBlockedFlag: t.blocked_by.length > 0 && !NOT_RUNNING.includes(t.status),
    // `confirmed` is absent on an older server: then nothing is claimed
    unconfirmed: isWorkItem(t) && WORKING.includes(t.status) && t.confirmed === false,
    deliveryState: !isWorkItem(t) || !DELIVERED.includes(t.status) ? null : t.confirmed
      ? "started"
      : t.received_at ? "received" : "queued",
    progress: note && REPORTING.includes(t.status) && t.last_progress ? { text: note, at: t.last_progress.at } : null,
    stalled: t.status === "stalled",
    pausedUntil: WORKING.includes(t.status) ? (t.paused_until ?? null) : null,
    waiting: t.status === "todo" || t.status === "in_review" ? (t.waiting ?? null) : null,
    waitingForAnswer: REPORTING.includes(t.status) && /^\s*BLOCKED\b/.test(t.last_progress?.note ?? ""),
    blockedQuestion: t.blocked === true && (t.status === "in_review" || t.status === "reviewing"),
  };
}
