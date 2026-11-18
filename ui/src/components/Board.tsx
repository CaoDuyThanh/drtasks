import { buildColumns, buildLanes, visibleColumns, type Column, type LaneBy } from "@/lib/board";
import type { Task } from "@/lib/api";
import { pts } from "@/lib/format";
import { KanbanCard } from "@/components/KanbanCard";
import type { SearchHit } from "@/lib/api";
import { matchLine } from "@/lib/search";
import { cn } from "@/lib/utils";

/** Every column and every lane cell has this width, so the header row and the lanes line up. On a
 *  phone a column is almost as wide as the screen and the strip snaps to it; from 768px the
 *  columns share the width, and the board scrolls sideways when they would get narrower than
 *  MIN_COLUMN_PX. */
const COLUMN_WIDTH = "w-[82vw] shrink-0 snap-start md:w-auto md:min-w-[11.5rem] md:flex-1 md:basis-0";
const MIN_COLUMN_PX = 184; // 11.5rem
const GAP_PX = 12; // gap-3
const PAD_PX = 24; // p-3 on both sides

const totals = (count: number, points: number) => `${count} ${count === 1 ? "item" : "items"} · ${pts(points)}`;

function Cell({ column, lane, pings, laneMode, matches }: { column: Column; lane: string; pings: Record<string, string>; laneMode: boolean; matches: ReadonlyMap<string, SearchHit> | null }) {
  return (
    <ul
      role="list"
      aria-label={column.def.label}
      data-column={column.def.key}
      data-lane={lane}
      className={cn(
        "flex flex-col gap-2 overflow-y-auto rounded-md bg-muted/40 p-1.5",
        laneMode ? "max-h-72 min-h-16" : "max-h-[60vh] min-h-24 md:max-h-[calc(100vh-24rem)]",
        COLUMN_WIDTH,
      )}
    >
      {column.cards.length === 0 && !laneMode && <li className="p-2 text-xs text-muted-foreground">No items</li>}
      {column.cards.map((t) => (
        <li key={t.id}>
          <KanbanCard item={t} pingedAt={pings[t.id]} match={matchLine(matches?.get(t.id))} />
        </li>
      ))}
    </ul>
  );
}

/**
 * The board: one header row with the totals of every column, then one band per swimlane (a single
 * band without a title when there are no swimlanes). Columns scroll up and down on their own; the
 * whole board scrolls sideways, and on a phone it snaps column by column.
 */
export function Board({
  items,
  all,
  laneBy,
  showEmpty,
  pings,
  matches = null,
}: {
  /** The work items that pass the filters. */
  items: Task[];
  /** Every item, containers included (to find the epic, feature or story of a card). */
  all: Task[];
  laneBy: LaneBy;
  showEmpty: boolean;
  /** When each stalled item was pinged. */
  pings: Record<string, string>;
  /** The server's text search: the field that matched, for cards whose match is not in the title. */
  matches?: ReadonlyMap<string, SearchHit> | null;
}) {
  const columns = visibleColumns(buildColumns(items), showEmpty);
  const lanes = buildLanes(items, laneBy, all);
  const laneMode = laneBy !== "none";

  return (
    <div data-testid="board-scroll" className="overflow-x-auto rounded-lg border bg-card snap-x snap-mandatory md:snap-none">
      <div className="w-max min-w-full md:w-full" style={{ minWidth: columns.length * MIN_COLUMN_PX + (columns.length - 1) * GAP_PX + PAD_PX }}>
        <div className="sticky top-0 z-20 flex gap-3 border-b bg-card p-3">
          {columns.map((c) => (
            <div key={c.def.key} data-testid={`column-header-${c.def.key}`} className={COLUMN_WIDTH}>
              <h2 className="text-sm font-semibold">{c.def.label}</h2>
              <p className="text-xs tabular-nums text-muted-foreground">
                {c.def.key === "cancelled" ? `${c.count} ${c.count === 1 ? "item" : "items"}` : totals(c.count, c.points)}
              </p>
            </div>
          ))}
        </div>

        {lanes.map((lane) => {
          const laneColumns = new Map(buildColumns(lane.items).map((c) => [c.def.key, c]));
          const cells = (
            <div className="flex gap-3 p-3">
              {columns.map((c) => (
                <Cell key={c.def.key} column={laneColumns.get(c.def.key)!} lane={lane.key} pings={pings} laneMode={laneMode} matches={matches} />
              ))}
            </div>
          );
          if (!laneMode) return <div key={lane.key}>{cells}</div>;
          return (
            <section key={lane.key} aria-label={`Lane: ${lane.label}`} className="border-b last:border-b-0">
              <div data-testid="lane-header" className="bg-muted/60">
                {/* the title stays in view while the board scrolls sideways */}
                <div className="sticky left-0 flex w-max max-w-[100vw] items-baseline gap-3 px-3 py-1.5">
                  <h3 className="text-sm font-semibold">{lane.label}</h3>
                  {lane.id && <span className="font-mono text-xs text-muted-foreground">{lane.id}</span>}
                  <p className="text-xs tabular-nums text-muted-foreground">{totals(lane.count, lane.points)}</p>
                </div>
              </div>
              {cells}
            </section>
          );
        })}
      </div>
    </div>
  );
}
