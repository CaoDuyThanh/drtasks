// The read-only JSON the server offers under /ui/api (no token; writes live under /api).

export interface Progress {
  done_points: number;
  total_points: number;
  unpointed: number;
}

/** An item as `/ui/api/tasks` returns it (only the fields the UI uses). */
export interface Task {
  id: string;
  /** epic, feature, story (containers), task, bug (work items). */
  kind: string;
  parent: string | null;
  /** Rolled-up progress of a container; null for a task or bug. */
  progress: Progress | null;
  tags: string[];
  /** The session this item is pinned to. */
  agent: string | null;
  agent_id?: string | null;
  priority: number;
  depends_on: string[];
  blocked_by: string[];
  project: string;
  title: string;
  assignee_role: string;
  points: number | null;
  /** Overall quality rating for a done task or bug, or computed average for a container. */
  rating?: number | null;
  rating_comment?: string | null;
  /** Rated descendant work items used for a container average; zero when none are rated. */
  rating_count?: number | null;
  /** backlog, todo, blocked, in_progress, stalled, in_review, reviewing, done; a container's status is
   *  computed from its children. A picked item is in_progress (a picked review reviewing) at once. */
  status: string;
  /** The session that holds the item. */
  holder: string | null;
  holder_id?: string | null;
  /** Whether the person confirmed branch and folder for the current hold. Older servers do not send it. */
  confirmed?: boolean;
  /** When the holder first acknowledged receiving a queued delivery. */
  received_at?: string | null;
  /** The latest note the holder reported with `drtasks progress` (markdown). */
  last_progress?: { note: string; at: string } | null;
  description?: string;
  acceptance?: string;
  /** The session that did the work, and where (confirmed with the person at `start`). */
  worker?: string | null;
  worker_id?: string | null;
  branch?: string | null;
  folder?: string | null;
  /** The owner role: the item's own, else its nearest ancestor's (`owner_from` names it). */
  owner_role?: string | null;
  /** `T-<n>` of the ancestor the owner is inherited from; null when it is the item's own or none. */
  owner_from?: string | null;
  /** The session that created the item; null for the person or for items made before this was recorded. */
  created_by?: string | null;
  created_by_id?: string | null;
  reviewer_role?: string | null;
  reviewer_agent?: string | null;
  reviewer_agent_id?: string | null;
  /** The session that holds the review. */
  reviewer?: string | null;
  reviewer_id?: string | null;
  return_to_id?: string | null;
  review_branch?: string | null;
  review_folder?: string | null;
  /** For a bug found in a review: the item it was found in. */
  found_in?: string | null;
  holder_seen_at?: string | null;
  /** Why a queued item (to do, or waiting for its review) is not handed out: computed, never stored; absent on an older server. */
  waiting?: Waiting | null;
  /** While the session that works on the item is limited (its Claude usage limit): when the limit ends. The status stays in progress. */
  paused_until?: string | null;
  created_at?: string;
  updated_at?: string;
  /** The timeline of a work item, from its history (older servers do not send these): when an
   *  agent first picked it, when it was approved (only while `done`), how often a review sent it
   *  back, and how long it waited in the queue. */
  first_started_at?: string | null;
  finished_at?: string | null;
  review_rounds?: number;
  /** The implementer handed the item in as blocked: it waits in review for an answer to its question. Only while in review; absent on an older server. */
  blocked?: boolean;
  wait_seconds?: number | null;
  /** A link to the issue this item tracks in an outside system (GitHub, Jira, ...), and the short label the server made from it (`org/repo#123`, `KEY-123`, or the host). Not every value is safe to link: see `lib/issue.ts`. */
  issue?: string | null;
  issue_label?: string | null;
  /** The token cost of the item (see `Cost`); absent on an older server. */
  cost?: Cost | null;
  /** The files attached to the item, oldest first; absent on an older server. */
  attachments?: Attachment[];
  /** When the item was last edited (`drtasks edit`), from its history; null or absent if never. */
  edited_at?: string | null;
  /** While the item is `cancelled`: when, and the reason (markdown) it was dropped with. */
  cancelled_at?: string | null;
  cancel_reason?: string | null;
  /** For a container: the time span of the work items below it. `end` is null while any is open. */
  span?: { start: string | null; end: string | null; open: boolean } | null;
}

/** A file attached to an item (no bytes: they are served from `/ui/files/<id>`). `kind` is `image` (png, jpeg, gif, webp, detected from the bytes) or `file` (always a download). */
export interface Attachment {
  id: number;
  name: string;
  size: number;
  mime: string;
  kind: "image" | "file" | string;
  created_at: string;
  by: string | null;
}

/** Token counts, four kinds kept apart (cache reads are nearly all of the volume). `null` is UNKNOWN: shown as n/a, never as 0. */
export interface Tokens {
  output: number | null;
  input: number | null;
  cache_write: number | null;
  cache_read: number | null;
}

/** One period in which a session worked on an item (`work`) or reviewed it (`review`). `tokens` is what it spent: last reported counts minus its start counts. */
export interface Segment {
  id: number;
  round: number;
  kind: "work" | "review" | string;
  /** Stable identity of the session; `session` is its historical label snapshot. */
  session_id?: string | null;
  session: string;
  /** `ok`, `unknown` (a count is missing) or `shared` (the session had two open segments: the counts are split). */
  state: string;
  started_at: string;
  /** `null` while the segment is open. */
  ended_at: string | null;
  /** `completed`, `released`, `cancelled` or `crashed`; `null` while open. */
  end_reason: string | null;
  model: string | null;
  last_changed_at: string | null;
  tokens: Tokens;
}

/** What an item cost: its segments and the sums (a container: the work items below it). A sum is `null` when nothing known contributes; `partial` means "at least". No money estimate. */
export interface Cost {
  segments: Segment[];
  work: Tokens;
  review: Tokens;
  total: Tokens;
  partial: boolean;
  unknown_segments: number;
  /** Work picks without a work segment (picked before the cost was counted); decided per pick, not per item. Absent on an older server. */
  uncounted_work?: number;
  /** Review picks without a review segment. Absent on an older server. */
  uncounted_review?: number;
}

/** One line of an item's history. `kind` can be one this UI does not know. */
export interface TaskEvent {
  at: string;
  kind: string;
  session: string | null;
  /** Stable identity of the session; `session` remains its historical label snapshot. */
  session_id?: string | null;
  text: string | null;
  /** Only on a `note` event: the session it was for, and what became of it. */
  to?: string | null;
  to_id?: string | null;
  delivery?: "queued" | "delivered" | "dropped" | null;
  delivered_at?: string | null;
}

/** One hit of `/ui/api/search`: the item, and, for a search with text, the field that matched and an excerpt with the match in [brackets]. Plain text: never markup. */
export interface SearchHit {
  id: string;
  kind: string;
  status: string;
  title: string;
  project: string;
  rating?: number | null;
  rating_comment?: string | null;
  rating_count?: number | null;
  field: string | null;
  excerpt: string | null;
  score: number | null;
}

export interface SearchResult {
  total: number;
  shown: number;
  limit: number;
  partial: boolean;
  hits: SearchHit[];
}

/** `/ui/api/tasks/:id`. */
export interface TaskDetail {
  task: Task;
  events: TaskEvent[];
  /** Ids of the direct children. */
  children: string[];
}

export interface OverviewData {
  projects: string[];
  totals: Progress;
  /** Number of work items (task, bug) per status; statuses without items are absent. */
  by_status: Record<string, number>;
}

/** `/ui/api/dashboard`: what the dashboard page shows (the token figures come with a later page). */
export interface DashboardData {
  project: string | null;
  days: number;
  from: string;
  to: string;
  generated_at: string;
  /** Work items per status; the six counted statuses are always present. */
  status_counts: Record<string, number>;
  attention: {
    reviews_waiting: { id: string; title: string; reason: string | null; role: string | null; since: string; age_secs: number | null }[];
    blocked: { id: string; title: string; blocked_by: string[] }[];
    stalled: { id: string; title: string; holder: string | null; holder_seen_at: string | null; age_secs: number | null }[];
    limited: { id: string; title: string; reason: string; agent: string | null; until: string | null }[];
  };
  agents: {
    id?: string;
    name: string;
    display_name: string;
    role: string;
    project: string;
    /** `listening`, `busy`, `limited`, `stalled` or `offline`. */
    state: string;
    connected: boolean;
    limited_until: string | null;
    /** The account's provider (`anthropic`, `openai`, ...), or null when the session has no account. */
    account_provider?: string | null;
    /** True for a Codex session (it has a Codex thread). */
    codex?: boolean;
    /** The session model, when known. */
    model?: string | null;
    holds: { id: string; title: string; status: string }[];
  }[];
  activity: { at: string; task: string; title: string; kind: string; session: string | null; text: string | null }[];
  /** The tokens of the range (see `server/src/dashboard.rs`): counts that are unknown are left out and counted in `without_cost`. */
  tokens: {
    totals: { work: TokenSum; review: TokenSum; total: TokenSum; completed: number };
    without_cost: number;
    top: { id: string; title: string; work: TokenSum; review: TokenSum; billable: number }[];
    series: {
      date: string;
      work: TokenSum;
      review: TokenSum;
      completed: number;
      avg_billable_per_completed: number | null;
    }[];
  };
}

/** A sum of known token counts. `billable` is output + fresh input + cache writes; `cache_read` is kept apart. */
export interface TokenSum {
  output: number;
  input: number;
  cache_write: number;
  cache_read: number;
  billable: number;
}

export class HttpError extends Error {
  constructor(
    readonly status: number,
    url: string,
  ) {
    super(`${url} answered ${status}`);
  }
}

async function getJson<T>(url: string, signal?: AbortSignal): Promise<T> {
  const res = await fetch(url, { signal, headers: { Accept: "application/json" } });
  if (!res.ok) throw new HttpError(res.status, url);
  return (await res.json()) as T;
}

export function fetchOverview(project?: string, range?: { from: string | null; toExclusive: string | null }, signal?: AbortSignal): Promise<OverviewData> {
  const params = new URLSearchParams();
  if (project) params.set("project", project);
  if (range?.from) params.set("range_start", range.from);
  if (range?.toExclusive) params.set("range_end", range.toExclusive);
  const query = params.toString();
  return getJson<OverviewData>(`/ui/api/overview${query ? `?${query}` : ""}`, signal);
}

/** Every item of every project; filtering is done in the page. */
export function fetchTasks(signal?: AbortSignal): Promise<Task[]> {
  return getJson<Task[]>("/ui/api/tasks", signal);
}

/**
 * The best matches for `q` in everything written about the items (title, description, acceptance
 * criteria, feedback, review comments, cancel reasons, notes, progress notes). Cancelled items are
 * included: the page hides them itself unless the Cancelled filter is on. At most 200.
 */
export function fetchSearch(q: string, signal?: AbortSignal): Promise<SearchResult> {
  const params = new URLSearchParams({ q, include_cancelled: "1", limit: "200" });
  return getJson<SearchResult>(`/ui/api/search?${params.toString()}`, signal);
}

/** The item with its history, or `null` when there is no such item (so "not found" is not an error to retry). */
export async function fetchTaskDetail(id: string, signal?: AbortSignal): Promise<TaskDetail | null> {
  try {
    return await getJson<TaskDetail>(`/ui/api/tasks/${encodeURIComponent(id)}`, signal);
  } catch (e) {
    if (e instanceof HttpError && (e.status === 404 || e.status === 400)) return null;
    throw e;
  }
}

/** Why a queued item sits in its queue (see `lib/limits.ts` for the words). */
export interface Waiting {
  /** limited, not_listening, pinned_limited or pinned_not_listening; for a review: no_reviewer_connected, all_reviewers_busy, pinned_not_connected, pinned_busy or only_implementer. */
  reason: string;
  role: string;
  /** The session the item is pinned to. */
  agent?: string | null;
  /** The earliest end of the limits that matter (UTC ISO). */
  first_reset?: string | null;
  /** When the pin on a limited agent is dropped (UTC ISO). */
  pin_drops_at?: string | null;
}

/** A registered session as `/ui/api/sessions` returns it. */
export interface Session {
  /** Stable server identity; the name is a mutable label. */
  id: string;
  name: string;
  project: string;
  role: string;
  /** A readable name; empty from an older server. */
  display_name?: string;
  last_seen: string;
  /** listening, busy, idle, stalled or limited (a newer server may add more). */
  state: string;
  /** While the session has reached its Claude usage limit: when it ends (UTC ISO). Absent otherwise and on an older server. */
  limited_until?: string | null;
  /** Ids of the items the session holds. */
  held: string[];
  /** The Codex thread the session works in (`register --codex-thread`); absent or null for a Claude session. */
  codex_thread?: string | null;
  /** A Codex session is reachable while the host bridge heartbeats for it (within the heartbeat timeout). */
  codex_reachable?: boolean;
  /** The model and the reasoning effort, when set; null or absent when unknown (never guessed). */
  model?: string | null;
  model_updated_at?: string | null;
  effort?: string | null;
  effort_updated_at?: string | null;
  /** A value set more than 24 hours ago. */
  model_stale?: boolean;
  effort_stale?: boolean;
  /** The provider account of the session (`register --account`), or null when it has none. */
  account?: { label: string; provider: string } | null;
}

/** One window of a provider account: `5h` or `weekly`. A window with no reading has a null percent and state `unknown`. */
export interface AccountWindow {
  window: "5h" | "weekly" | string;
  used_percent: number | null;
  /** When the window resets (UTC ISO), when the source says so. */
  resets_at: string | null;
  updated_at: string | null;
  source: string | null;
  /** fresh, stale (older than the server's setting), reset (its reset time has passed) or unknown (no reading). */
  state: "fresh" | "stale" | "reset" | "unknown" | string;
  age_secs: number | null;
}

/** A provider account and its quota windows (`GET /ui/api/accounts`). */
export interface Account {
  label: string;
  provider: string;
  /** How many sessions name this account. */
  sessions: number;
  /** A window at or above this percent is a warning (`DRTASKS_QUOTA_WARN_PERCENT`). */
  warn_percent: number;
  windows: AccountWindow[];
}

export function fetchSessions(signal?: AbortSignal): Promise<Session[]> {
  return getJson<Session[]>("/ui/api/sessions", signal);
}

/**
 * When each held item was started by its holder, `{ "T-5": "<iso time>" }`. An older server has no
 * such route: then the panel simply shows no "since".
 */
export async function fetchHeldSince(signal?: AbortSignal): Promise<Record<string, string>> {
  try {
    return await getJson<Record<string, string>>("/ui/api/held-since", signal);
  } catch {
    return {};
  }
}

/**
 * When the server first asked the holder of each `stalled` item whether it is still working,
 * `{ "T-5": "<iso time>" }`. An older server has no such route: then no time is shown.
 */
export async function fetchPings(signal?: AbortSignal): Promise<Record<string, string>> {
  try {
    return await getJson<Record<string, string>>("/ui/api/pings", signal);
  } catch {
    return {};
  }
}

/** The dashboard of one project (all projects when none is given). Read-only. */
export function fetchDashboard(project?: string, days?: number, signal?: AbortSignal): Promise<DashboardData> {
  const params = new URLSearchParams();
  if (project) params.set("project", project);
  if (days) params.set("days", String(days));
  const query = params.toString() ? `?${params}` : "";
  return getJson<DashboardData>(`/ui/api/dashboard${query}`, signal);
}

/** The provider accounts with their quota windows (read-only; no token). */
export function fetchAccounts(signal?: AbortSignal): Promise<Account[]> {
  return getJson<Account[]>("/ui/api/accounts", signal);
}
