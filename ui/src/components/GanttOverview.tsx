import { useRef, useState, type KeyboardEvent, type PointerEvent as ReactPointerEvent } from "react";
import { barFor, describeRange, type GanttRow } from "@/lib/gantt";
import {
  centerWindow,
  jumpTo,
  moveFraction,
  moveWindow,
  overviewWindow,
  resizeEdge,
  resizeFraction,
  zoomAround,
  type Range,
} from "@/lib/ganttRange";
import { statusInfo, type StatusGroup } from "@/lib/status";
import { useElementWidth } from "@/lib/useElementWidth";
import { cn } from "@/lib/utils";

/** One row of the strip is this high, so a few dozen rows stay a thin strip. */
const MIN_ROW_PX = 1.5;
const MAX_ROW_PX = 4;
const MAX_BARS_PX = 64;
const MIN_TRACK_PX = 24;
/** The window is at least this wide, so it can be grabbed. */
const MIN_WINDOW_PX = 12;
const HANDLE_PX = 10;
/** An arrow key moves by this share of the visible range. */
const KEY_STEP = 0.1;
const KEY_ZOOM = 1.25;

const colour = (group: StatusGroup) => `hsl(var(--status-${group}))`;

type Drag = { mode: "move" | "from" | "to"; startX: number; start: Range; pointerId: number };

/**
 * Markwhen's minimap: every visible row in miniature across the WHOLE time span, with a window
 * for the visible range. Drag the window to pan, drag its edges to change the range, click outside
 * it to put it there. From the keyboard: arrows move by 10%, Shift+arrows resize, Home and End
 * jump, + and - zoom; the range is said in words (`aria-valuetext`) and announced after a key.
 */
export function GanttOverview({
  rows,
  range,
  extent,
  now,
  chartWidth,
  onChange,
}: {
  rows: GanttRow[];
  range: Range;
  /** The whole span the strip shows. */
  extent: Range;
  now: number;
  /** The width of the chart: the zoom limits depend on it. */
  chartWidth: number;
  /** `final`: the gesture or key step is done (the range can be written to the URL). */
  onChange: (range: Range, final: boolean) => void;
}) {
  const [track, setTrack] = useState<HTMLDivElement | null>(null);
  const stripWidth = useElementWidth(track);
  const drag = useRef<Drag | null>(null);
  const suppressClick = useRef(false);
  const [announcement, setAnnouncement] = useState("");

  const rowPx = Math.min(MAX_ROW_PX, Math.max(MIN_ROW_PX, MAX_BARS_PX / Math.max(1, rows.length)));
  const height = Math.max(MIN_TRACK_PX, Math.round(rows.length * rowPx));
  const win = overviewWindow(range, extent, stripWidth);
  const width = Math.max(MIN_WINDOW_PX, win.width);
  const left = Math.min(Math.max(0, win.x), Math.max(0, stripWidth - width));
  const valuetext = `Showing ${describeRange(range)}`;

  const begin = (mode: Drag["mode"]) => (e: ReactPointerEvent<HTMLElement>) => {
    if (e.button !== 0) return;
    drag.current = { mode, startX: e.clientX, start: range, pointerId: e.pointerId };
    suppressClick.current = false;
    e.currentTarget.setPointerCapture?.(e.pointerId);
  };
  const rangeFor = (d: Drag, x: number) => {
    const dx = x - d.startX;
    return d.mode === "move" ? moveWindow(d.start, dx, extent, stripWidth) : resizeEdge(d.start, d.mode, dx, extent, stripWidth, chartWidth);
  };
  const onMove = (e: ReactPointerEvent<HTMLElement>) => {
    const d = drag.current;
    if (d && d.pointerId === e.pointerId) onChange(rangeFor(d, e.clientX), false);
  };
  const end = (e: ReactPointerEvent<HTMLElement>) => {
    const d = drag.current;
    if (!d || d.pointerId !== e.pointerId) return;
    drag.current = null;
    suppressClick.current = true; // the click that follows a drag is not a click
    onChange(rangeFor(d, e.clientX), true);
  };

  const onTrackClick = (e: React.MouseEvent<HTMLDivElement>) => {
    if (suppressClick.current) {
      suppressClick.current = false;
      return;
    }
    if ((e.target as HTMLElement).closest("[data-overview-control]")) return;
    const x = e.clientX - (track?.getBoundingClientRect().left ?? 0);
    onChange(centerWindow(range, x, extent, stripWidth), true);
  };

  const step = (next: Range) => {
    onChange(next, true);
    setAnnouncement(`Showing ${describeRange(next)}`);
  };
  const onWindowKey = (e: KeyboardEvent<HTMLElement>) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const dir = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
    let next: Range | null = null;
    if (dir) next = e.shiftKey ? resizeFraction(range, "to", dir * KEY_STEP, chartWidth) : moveFraction(range, dir * KEY_STEP);
    else if (e.key === "Home") next = jumpTo(range, extent, "start");
    else if (e.key === "End") next = jumpTo(range, extent, "end");
    else if (e.key === "+" || e.key === "=") next = zoomAround(range, KEY_ZOOM, 0.5, chartWidth);
    else if (e.key === "-" || e.key === "_") next = zoomAround(range, 1 / KEY_ZOOM, 0.5, chartWidth);
    if (!next) return;
    e.preventDefault();
    step(next);
  };
  const onHandleKey = (edge: "from" | "to") => (e: KeyboardEvent<HTMLElement>) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const dir = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
    if (!dir) return;
    e.preventDefault();
    step(resizeFraction(range, edge, dir * KEY_STEP, chartWidth));
  };

  const control = "absolute top-0 h-full focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring";
  const percent = Math.min(100, Math.max(0, Math.round((left / Math.max(1, stripWidth)) * 100)));

  return (
    <section aria-label="Overview of the time range" data-testid="gantt-overview" className="space-y-1.5">
      <p data-testid="range-text" className="text-xs tabular-nums text-muted-foreground">
        {describeRange(range)}
      </p>

      <div
        ref={setTrack}
        data-testid="overview-track"
        className="relative w-full touch-none select-none overflow-hidden rounded-md border bg-card"
        style={{ height }}
        onPointerMove={onMove}
        onPointerUp={end}
        onPointerCancel={end}
        onClick={onTrackClick}
      >
        <svg aria-hidden="true" width={stripWidth} height={height} className="absolute left-0 top-0">
          {rows.map((row, i) => {
            const bar = barFor(row.node.item, now, extent, stripWidth);
            const group = statusInfo(row.node.item.status).group;
            const y = i * rowPx;
            const h = Math.max(1, rowPx - 0.6);
            return (
              <g key={row.id} data-testid={`overview-bar-${row.id}`}>
                {bar.queue && <rect data-part="queue" x={bar.queue.x} y={y} width={Math.max(0.5, bar.queue.width)} height={h} style={{ fill: "hsl(var(--muted-foreground) / 0.35)" }} />}
                {bar.run && (
                  <rect
                    data-part="run"
                    x={bar.run.x}
                    y={bar.kind === "container" ? y + h / 4 : y}
                    width={Math.max(1, bar.run.width)}
                    height={bar.kind === "container" ? h / 2 : h}
                    style={{ fill: bar.kind === "container" ? "hsl(var(--foreground) / 0.6)" : colour(group) }}
                  />
                )}
                {bar.marker && <rect data-part="marker" x={bar.marker.x - 1.5} y={y} width={3} height={h} style={{ fill: "hsl(var(--muted-foreground))" }} />}
              </g>
            );
          })}
        </svg>

        <div
          data-testid="overview-window"
          data-overview-control=""
          role="slider"
          tabIndex={0}
          aria-label="Visible time range"
          aria-orientation="horizontal"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent}
          aria-valuetext={valuetext}
          className={cn(control, "cursor-grab rounded-sm border-2 border-primary bg-primary/15 active:cursor-grabbing")}
          style={{ left, width }}
          onPointerDown={begin("move")}
          onKeyDown={onWindowKey}
        />
        <div
          data-testid="overview-handle-from"
          data-overview-control=""
          role="slider"
          tabIndex={0}
          aria-label="Start of the visible range"
          aria-orientation="horizontal"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={percent}
          aria-valuetext={describeRange(range).split(" to ")[0]}
          className={cn(control, "cursor-ew-resize rounded-sm bg-primary/60")}
          style={{ left: left - HANDLE_PX / 2, width: HANDLE_PX }}
          onPointerDown={begin("from")}
          onKeyDown={onHandleKey("from")}
        />
        <div
          data-testid="overview-handle-to"
          data-overview-control=""
          role="slider"
          tabIndex={0}
          aria-label="End of the visible range"
          aria-orientation="horizontal"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={Math.min(100, percent + Math.round((width / Math.max(1, stripWidth)) * 100))}
          aria-valuetext={describeRange(range).split(" to ")[1].replace(/ \(.*$/, "")}
          className={cn(control, "cursor-ew-resize rounded-sm bg-primary/60")}
          style={{ left: left + width - HANDLE_PX / 2, width: HANDLE_PX }}
          onPointerDown={begin("to")}
          onKeyDown={onHandleKey("to")}
        />
      </div>

      {/* said after a key press only: a drag would announce every frame */}
      <p data-testid="overview-announce" role="status" aria-live="polite" className="sr-only">
        {announcement}
      </p>
    </section>
  );
}
