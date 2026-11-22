import type { Segment, Session, Task } from "@/lib/api";
import { tokenVolume } from "@/lib/cost";
import { sessionProvider } from "@/lib/provider";
import { isContainer } from "@/lib/tree";

export interface AccountTokenTotal {
  label: string;
  total: number | null;
  partial: boolean;
}

export interface ProviderTokenTotal {
  /** Provider key such as `anthropic` or `openai`; null means no clue identified it. */
  provider: string | null;
  /** Output + fresh input + cache writes; null means every segment was unknown. */
  total: number | null;
  /** At least one segment has no complete billable count. */
  partial: boolean;
  /** Account totals are included only when this provider has more than one account. */
  accounts: AccountTokenTotal[] | null;
}

interface Accumulator {
  total: number;
  hasKnown: boolean;
  partial: boolean;
}

interface ProviderAccumulator extends Accumulator {
  provider: string | null;
  accounts: Map<string, Accumulator>;
}

function add(acc: Accumulator, segment: Segment) {
  const volume = tokenVolume(segment.tokens);
  if (volume !== null) {
    acc.total += volume;
    acc.hasKnown = true;
  }
  if (volume === null || segment.state === "unknown") acc.partial = true;
}

/**
 * Group segment billable tokens by provider and, only when useful, account. Account provider data
 * takes precedence through `sessionProvider`; a recognizable segment model is the fallback.
 */
export function providerTokenBreakdown(segments: Segment[], sessions: Session[], unknownRemainder = false): ProviderTokenTotal[] {
  const sessionsById = new Map(sessions.map((session) => [session.id, session]));
  const providers = new Map<string, ProviderAccumulator>();

  for (const segment of segments) {
    const session = segment.session_id ? sessionsById.get(segment.session_id) : undefined;
    const provider = sessionProvider({
      account: session?.account,
      codex_thread: session?.codex_thread,
      model: session?.model,
    }) ?? sessionProvider({ model: segment.model });
    const providerKey = provider ?? "";
    let group = providers.get(providerKey);
    if (!group) {
      group = { provider, total: 0, hasKnown: false, partial: false, accounts: new Map() };
      providers.set(providerKey, group);
    }
    add(group, segment);

    const accountLabel = session?.account?.label.trim() || null;
    const accountKey = accountLabel ?? "";
    let account = group.accounts.get(accountKey);
    if (!account) {
      account = { total: 0, hasKnown: false, partial: false };
      group.accounts.set(accountKey, account);
    }
    add(account, segment);
  }

  // Old picks can have a partial total without a segment to identify their provider or report counts.
  if (unknownRemainder) {
    let unknown = providers.get("");
    if (!unknown) {
      unknown = { provider: null, total: 0, hasKnown: false, partial: true, accounts: new Map() };
      providers.set("", unknown);
    }
    unknown.partial = true;
    let account = unknown.accounts.get("");
    if (!account) {
      account = { total: 0, hasKnown: false, partial: true };
      unknown.accounts.set("", account);
    }
    account.partial = true;
  }

  return [...providers.values()]
    .sort((a, b) => a.provider === null ? (b.provider === null ? 0 : 1) : b.provider === null ? -1 : a.provider.localeCompare(b.provider))
    .map((group) => ({
      provider: group.provider,
      total: group.hasKnown ? group.total : null,
      partial: group.partial,
      accounts: group.accounts.size > 1
        ? [...group.accounts.entries()]
            .sort(([a], [b]) => (a || "~").localeCompare(b || "~"))
            .map(([label, account]) => ({
              label: label || "No account",
              total: account.hasKnown ? account.total : null,
              partial: account.partial,
            }))
        : null,
    }));
}

/** Segments directly on a work item, or the work-item descendants of a container. */
export function taskSegments(item: Task, allItems: Task[]): Segment[] {
  if (!isContainer(item)) return item.cost?.segments ?? [];

  const descendants = new Set([item.id]);
  let changed = true;
  while (changed) {
    changed = false;
    for (const candidate of allItems) {
      if (!descendants.has(candidate.id) && candidate.parent && descendants.has(candidate.parent)) {
        descendants.add(candidate.id);
        changed = true;
      }
    }
  }

  return allItems
    .filter((candidate) => descendants.has(candidate.id) && !isContainer(candidate))
    .flatMap((candidate) => candidate.cost?.segments ?? []);
}
