import type { Task } from "@/lib/api";
import { points } from "@/lib/format";
import { isContainer, percent } from "@/lib/tree";

/** A work item shows its own points; a container shows done/total, a progress bar and the percent. */
export function PointsCell({ item }: { item: Task }) {
  if (!isContainer(item)) {
    if (item.points === null) {
      return (
        <span className="text-muted-foreground">
          <span aria-hidden="true">–</span>
          <span className="sr-only">no points</span>
        </span>
      );
    }
    return <span className="tabular-nums">{points(item.points)}</span>;
  }
  const progress = item.progress ?? { done_points: 0, total_points: 0, unpointed: 0 };
  const pct = percent(progress);
  return (
    <div className="flex min-w-[8rem] flex-col gap-1">
      <div className="flex items-baseline justify-between gap-3 tabular-nums">
        <span>{`${points(progress.done_points)}/${points(progress.total_points)}`}</span>
        <span className="text-muted-foreground">{`${pct}%`}</span>
      </div>
      <div
        role="progressbar"
        aria-label={`Progress of ${item.id}`}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={pct}
        className="h-1.5 w-full overflow-hidden rounded-full bg-secondary"
      >
        <div className="h-full bg-status-done" style={{ width: `${pct}%` }} />
      </div>
      {progress.unpointed > 0 && (
        <span className="text-xs text-status-blocked">{`${progress.unpointed} without points`}</span>
      )}
    </div>
  );
}
