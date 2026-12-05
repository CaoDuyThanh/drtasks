import type { TaskEvent } from "@/lib/api";

const LABELS: Record<string, string> = {
  created: "Created",
  assigned: "Assigned",
  started: "Started",
  progress: "Progress note",
  ping: "Ping sent",
  taken_back: "Taken back",
  pin_dropped: "Pin dropped",
  completed: "Completed",
  rejected: "Rejected",
  blocked: "Blocked: question",
  answered: "Answered",
  approved: "Approved",
  released: "Released",
  cancelled: "Cancelled",
  reopened: "Reopened",
  note: "Note",
  issue: "Issue changed",
  edited: "Edited",
  attached: "Attached",
  removed: "Attachment removed",
  review_assigned: "Review assigned",
  review_started: "Review started",
  review_released: "Review released",
  tagged: "Tag added",
  untagged: "Tag removed",
  pinned: "Pinned",
  unpinned: "Unpinned",
  priority: "Priority changed",
  depends: "Dependency added",
  undepends: "Dependency removed",
  reviewer_role: "Reviewer role changed",
  reviewer_agent: "Review pin changed",
  owner_role: "Owner role changed",
  unready: "Returned to backlog",
  rated: "Rated",
};

/** A readable name for an event kind; a kind this UI does not know becomes "Waiting for legal". */
export function eventLabel(kind: string, text?: string | null): string {
  if (kind === "rated" && text) {
    try {
      const value: unknown = JSON.parse(text);
      const rating = value && typeof value === "object" && "new" in value ? (value as { new?: unknown }).new : null;
      if (typeof rating === "number" && Number.isInteger(rating)) {
        return `Rated ${rating}/10`;
      }
    } catch {
      // Keep a readable generic label for older or malformed event text.
    }
  }
  if (LABELS[kind]) return LABELS[kind];
  const words = kind.replace(/_/g, " ").trim();
  return words ? words.charAt(0).toUpperCase() + words.slice(1) : "Event";
}

export type RoundOutcome = "rejected" | "approved" | "open";

export type TimelineItem =
  | { type: "event"; event: TaskEvent }
  | { type: "round"; round: number; events: TaskEvent[]; outcome: RoundOutcome };

/**
 * Group the history into review rounds. A round starts at a `completed` event and runs, with
 * everything the reviewer side recorded, up to and including the verdict (`rejected` or
 * `approved`). A round without a verdict yet is `open`. Everything else stays a plain event.
 */
export function groupTimeline(events: TaskEvent[]): TimelineItem[] {
  const items: TimelineItem[] = [];
  let open: Extract<TimelineItem, { type: "round" }> | null = null;
  let rounds = 0;
  for (const event of events) {
    if (event.kind === "completed") {
      open = { type: "round", round: ++rounds, events: [event], outcome: "open" };
      items.push(open);
    } else if (open && (event.kind === "rejected" || event.kind === "approved")) {
      open.events.push(event);
      open.outcome = event.kind;
      open = null;
    } else if (open) {
      open.events.push(event);
    } else {
      items.push({ type: "event", event });
    }
  }
  return items;
}

/** One field an `edit` changed: its old and new value as the server recorded them. */
export interface EditChange {
  field: string;
  label: string;
  /** A long text (markdown): shown with a collapsed "Previous version" instead of inline. */
  text: boolean;
  old: unknown;
  new: unknown;
}

const EDIT_FIELDS: Record<string, { label: string; text: boolean }> = {
  title: { label: "Title", text: false },
  description: { label: "Description", text: true },
  acceptance: { label: "Acceptance criteria", text: true },
  points: { label: "Points", text: false },
  role: { label: "Role", text: false },
  reviewer_role: { label: "Reviewer role", text: false },
  owner_role: { label: "Owner role", text: false },
  priority: { label: "Priority", text: false },
  kind: { label: "Kind", text: false },
  parent: { label: "Parent", text: false },
};
const EDIT_ORDER = Object.keys(EDIT_FIELDS);

/**
 * The fields an `edited` event changed. Its text is a JSON object `{field: {old, new}}` written by
 * the server; anything else (another kind of event, text that is not that object) gives `null`, and
 * an entry that is not an `{old, new}` pair is skipped. Known fields come first, in a fixed order.
 */
export function parseEdit(event: TaskEvent): EditChange[] | null {
  if (event.kind !== "edited" || !event.text) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(event.text);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
  const changes: EditChange[] = [];
  for (const [field, value] of Object.entries(parsed as Record<string, unknown>)) {
    if (!value || typeof value !== "object" || Array.isArray(value) || !("old" in value) || !("new" in value)) continue;
    const known = EDIT_FIELDS[field];
    const words = field.replace(/_/g, " ").trim();
    changes.push({
      field,
      label: known?.label ?? (words ? words.charAt(0).toUpperCase() + words.slice(1) : "Field"),
      text: known?.text ?? false,
      old: (value as { old: unknown }).old,
      new: (value as { new: unknown }).new,
    });
  }
  const rank = (f: string) => {
    const i = EDIT_ORDER.indexOf(f);
    return i === -1 ? EDIT_ORDER.length : i;
  };
  return changes.sort((a, b) => rank(a.field) - rank(b.field));
}

/** A value of an edit as text: `none` for nothing, the text or number as it is. Never markup. */
export function editValue(value: unknown): string {
  if (value === null || value === undefined || value === "") return "none";
  return typeof value === "string" ? value : String(value);
}
