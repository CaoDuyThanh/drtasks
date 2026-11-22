import type { Cost, Segment, Task, Tokens } from "@/lib/api";
import { anyKnown, idleMinutes, TOKEN_KINDS } from "@/lib/cost";
import { exactTokens, formatTokens } from "@/lib/format";
import { formatAbsolute } from "@/lib/time";
import { isContainer } from "@/lib/tree";
import { cn } from "@/lib/utils";
import { TokenBreakdownTooltip } from "@/components/TokenBreakdownTooltip";
import type { Session } from "@/lib/api";
import { tokenVolume } from "@/lib/cost";
import { providerTokenBreakdown, taskSegments } from "@/lib/providerTokens";

/** An unknown value: `n/a` on screen, "not available" for assistive technology. Never 0. */
export function NotAvailable({ className }: { className?: string }) {
  return (
    <span title="not available" className={className}>
      <span aria-hidden="true">n/a</span>
      <span className="sr-only">not available</span>
    </span>
  );
}

/** A token count: short (one decimal, K, M or B) with the exact number in the title, or n/a. */
export function TokenCount({ value }: { value: number | null | undefined }) {
  if (value === null || value === undefined) return <NotAvailable />;
  return (
    <span title={exactTokens(value)} className="tabular-nums">
      {formatTokens(value)}
    </span>
  );
}

const num = "px-3 py-1.5 text-right tabular-nums";

/** One row of tokens: the four kinds, each its own cell. */
function KindCells({ tokens }: { tokens: Tokens }) {
  return (
    <>
      {TOKEN_KINDS.map(([k]) => (
        <td key={k} className={num}>
          <TokenCount value={tokens[k]} />
        </td>
      ))}
    </>
  );
}

function Time({ iso }: { iso: string }) {
  return (
    <time dateTime={iso} className="whitespace-nowrap tabular-nums">
      {formatAbsolute(iso)}
    </time>
  );
}

function SegmentRow({ s, now }: { s: Segment; now: number }) {
  const idle = idleMinutes(s, now);
  return (
    <tr className="border-b last:border-b-0">
      <td className="px-3 py-1.5 tabular-nums">{s.round}</td>
      <td className="px-3 py-1.5">{s.kind}</td>
      <td className="max-w-[10rem] break-all px-3 py-1.5" title={s.model ? `Model: ${s.model}` : undefined}>
        {s.session}
      </td>
      <KindCells tokens={s.tokens} />
      <td className="px-3 py-1.5">
        <Time iso={s.started_at} />
      </td>
      <td className="px-3 py-1.5">
        {s.ended_at === null ? (
          <span className="flex flex-col">
            <span>so far</span>
            {idle !== null && <span className="text-xs text-status-blocked">{`no activity for ${idle} min`}</span>}
          </span>
        ) : (
          <span className="flex flex-col">
            <Time iso={s.ended_at} />
            {s.end_reason && <span className="text-xs text-muted-foreground">{`(${s.end_reason})`}</span>}
          </span>
        )}
      </td>
    </tr>
  );
}

const th = "px-3 py-1.5 font-medium";

function BillableTokens({ task, sessions, allItems }: { task: Task; sessions: Session[]; allItems: Task[] }) {
  const cost = task.cost;
  const total = tokenVolume(cost?.total);
  const unknownRemainder = !!(cost?.uncounted_work || cost?.uncounted_review) || (!!cost?.partial && cost.segments.length === 0);
  const breakdown = providerTokenBreakdown(taskSegments(task, allItems), sessions, unknownRemainder);
  const label = total === null ? "Billable tokens not available" : `Billable tokens ${cost?.partial ? "at least " : ""}${formatTokens(total)}`;
  return (
    <p className="flex flex-wrap items-center gap-x-2 text-sm">
      <span className="text-muted-foreground">Billable tokens</span>
      <TokenBreakdownTooltip breakdown={breakdown} accessibleName={label}>
        <span className="tabular-nums">
          {total === null ? <NotAvailable /> : <>{cost?.partial && <span aria-hidden="true">≥ </span>}{formatTokens(total)}</>}
        </span>
      </TokenBreakdownTooltip>
    </p>
  );
}

/** The sums for work, review and both: four kinds each, never one blended number. */
function Totals({ cost, caption }: { cost: Cost; caption: string }) {
  const rows: [string, Tokens][] = [
    ["Work", cost.work],
    ["Review", cost.review],
    ["Both", cost.total],
  ];
  return (
    <div className="relative overflow-x-auto rounded-md border" tabIndex={0}>
      <table className="w-full border-collapse text-left text-sm">
        <caption className="px-3 py-1.5 text-left text-xs font-medium text-muted-foreground">{caption}</caption>
        <thead className="border-b bg-muted/50">
          <tr>
            <th scope="col" className={th}>
              <span className="sr-only">Kind of work</span>
            </th>
            {TOKEN_KINDS.map(([k, label]) => (
              <th key={k} scope="col" className={cn(th, "text-right")}>
                {label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map(([label, tokens]) => (
            <tr key={label} className="border-b last:border-b-0">
              <th scope="row" className="px-3 py-1.5 font-medium">
                {label}
              </th>
              <KindCells tokens={tokens} />
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** Why a sum is "at least": segments without counts, and picks that have no segment at all (picked before the cost was counted), said per pick. */
function partialNote(cost: Cost, container: boolean): string {
  const reasons: string[] = [];
  const n = cost.unknown_segments;
  if (n > 0) reasons.push(`${n} ${n === 1 ? "segment is" : "segments are"} n/a`);
  const picks = (count: number, one: string, many: string) => {
    if (count === 1) reasons.push(`${one} was picked before the cost was counted`);
    else if (count > 1) reasons.push(`${count} ${many} were made before the cost was counted`);
  };
  const work = cost.uncounted_work ?? 0;
  const review = cost.uncounted_review ?? 0;
  if (container) {
    if (work + review > 0) reasons.push("some items were picked before the cost was counted");
  } else {
    picks(work, "the work", "work picks");
    picks(review, "a review", "review picks");
  }
  if (reasons.length === 0) reasons.push("some items were picked before the cost was counted"); // an older server says partial without saying why
  return `At least: ${reasons.join("; ")}, so these sums leave out what they spent.`;
}

/**
 * The cost of an item: a table of its segments (work and review rounds) and the sums, as plain
 * text from the data (nothing here is markdown or a link). Unknown is n/a, never 0; a sum that
 * leaves out an unknown segment says "at least". No money estimate: token counts only.
 */
export function CostSection({ task, now, sessions = [], allItems = [task] }: { task: Task; now: number; sessions?: Session[]; allItems?: Task[] }) {
  const cost = task.cost;
  if (!cost) {
    return <p className="text-sm text-muted-foreground">The cost is not available: this server does not send it.</p>;
  }
  const container = isContainer(task);
  if (!container && cost.segments.length === 0) {
    return (
      <p className="text-sm text-muted-foreground">
        {cost.partial ? (
          <>
            <NotAvailable /> It was picked before the cost was counted, and that cannot be filled in afterwards.
          </>
        ) : (
          <>
            <NotAvailable /> It was not picked yet: nothing has been spent on it.
          </>
        )}
      </p>
    );
  }
  if (container && !anyKnown(cost.total)) {
    return (
      <div className="space-y-2">
        <BillableTokens task={task} sessions={sessions} allItems={allItems} />
        <p className="text-sm text-muted-foreground"><NotAvailable /> No work item below it has counts yet.</p>
      </div>
    );
  }
  return (
    <div className="space-y-3">
      <BillableTokens task={task} sessions={sessions} allItems={allItems} />
      {!container && (
        <div className="relative overflow-x-auto rounded-md border" tabIndex={0}>
          <table className="w-full border-collapse text-left text-sm">
            <caption className="px-3 py-1.5 text-left text-xs font-medium text-muted-foreground">Tokens per segment: one row for each time a session worked on or reviewed it</caption>
            <thead className="border-b bg-muted/50">
              <tr>
                <th scope="col" className={th}>Round</th>
                <th scope="col" className={th}>Kind</th>
                <th scope="col" className={th}>Session</th>
                {TOKEN_KINDS.map(([k, label]) => (
                  <th key={k} scope="col" className={cn(th, "text-right")}>
                    {label}
                  </th>
                ))}
                <th scope="col" className={th}>Started</th>
                <th scope="col" className={th}>Ended</th>
              </tr>
            </thead>
            <tbody>
              {cost.segments.map((s) => (
                <SegmentRow key={s.id} s={s} now={now} />
              ))}
            </tbody>
          </table>
        </div>
      )}
      <Totals cost={cost} caption={container ? "Totals of the work items below it" : "Totals"} />
      {cost.partial && (
        <p data-testid="cost-partial" className="text-sm text-status-blocked">
          {partialNote(cost, container)}
        </p>
      )}
    </div>
  );
}
