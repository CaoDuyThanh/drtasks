import { Ban, ChevronDown, ChevronRight, Crosshair } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type MouseEvent as ReactMouseEvent, type PointerEvent as ReactPointerEvent } from "react";
import { KindIcon } from "@/components/KindIcon";
import { TaskLink } from "@/components/TaskLink";
import { Button } from "@/components/ui/button";
import { axisTicks, barFor, dependencyArrows, describeBar, ROW_HEIGHT, type Bar, type GanttRow } from "@/lib/gantt";
import { moveFraction, panBy, wheelFactor, xAtTime, zoomAround, type Range } from "@/lib/ganttRange";
import type { SearchHit } from "@/lib/api";
import { matchLine } from "@/lib/search";
import { statusInfo, type StatusGroup } from "@/lib/status";
import { cn } from "@/lib/utils";

const HEADER_HEIGHT = 54;
/** The part of the axis with the ticks; below it is the strip with the "Today" label. */
const TICKS_HEIGHT = 36;
const TOOLTIP_WIDTH = 288;
/** A pointer has to move this far before a press becomes a drag (below it, it is a click). */
const DRAG_THRESHOLD_PX = 3;
/** + and - and the arrows. */
const KEY_ZOOM = 1.25;
const KEY_PAN = 0.1;
/** The chart writes the URL this long after the wheel stops. */
const WHEEL_SETTLE_MS = 250;
/** Bars are cut a little outside the visible edge, so no bar has a visible cut end. */
const EDGE_PX = 4;

/** The text colour of a status icon (full class names, for Tailwind). */
const GROUP_TEXT: Record<StatusGroup, string> = {
  todo: "text-status-todo",
  blocked: "text-status-blocked",
  active: "text-status-active",
  review: "text-status-review",
  stalled: "text-status-stalled",
  done: "text-status-done",
  cancelled: "text-status-cancelled",
};

const colour = (group: StatusGroup, alpha?: number) => `hsl(var(--status-${group})${alpha === undefined ? "" : ` / ${alpha}`})`;

/** How a run bar is filled. Colour is one signal; the pattern and the open end are others, and the tooltip says it in words. */
function runStyle(group: StatusGroup, open: boolean, stalled: boolean): CSSProperties {
  // a cancelled bar is neutral grey and never open-ended: it ended when the item was dropped
  if (group === "cancelled") return { backgroundColor: colour(group), opacity: 0.8 };
  if (stalled) return { backgroundImage: `repeating-linear-gradient(135deg, ${colour(group)} 0 5px, ${colour(group, 0.4)} 5px 10px)` };
  if (open) return { backgroundImage: `linear-gradient(to right, ${colour(group)} 55%, ${colour(group, 0.3)})` };
  return { backgroundColor: colour(group) };
}

interface Active {
  id: string;
  /** Where the bar starts, so the tooltip stays near it. */
  x: number;
}

type Gesture =
  | { kind: "drag"; startX: number; start: Range; dragging: boolean }
  | { kind: "pinch"; distance: number; centreX: number; start: Range; moved: boolean };

/**
 * The chart: a column with the tree (id, title, status) on the left and, in the same rows, the
 * timeline of the visible `range`. Read-only. The range is changed with the mouse (Ctrl+wheel
 * zooms around the pointer, Shift+wheel and a sideways wheel pan, dragging pans), with two fingers,
 * and with the keyboard; the owner decides what to do with it (`onRangeChange`).
 *
 * Rows are the keyboard's way in (one link each, which opens the task drawer); the bars are the
 * mouse's way to the same place and are hidden from assistive technology, which gets the same
 * information as text (the row's description and the tooltip).
 */
export function GanttChart({
  rows,
  range,
  width,
  now,
  selectedId,
  timelineRef,
  hintId,
  cancelledIds,
  matches = null,
  onRangeChange,
  onAll,
  onToday,
  onSelect,
  onFit,
  onToggle,
}: {
  rows: GanttRow[];
  range: Range;
  /** The width of the timeline in pixels. */
  width: number;
  now: number;
  selectedId: string | null;
  /** Receives the element whose width is the width of the timeline. */
  timelineRef: (el: HTMLDivElement | null) => void;
  /** The id of the text that explains the keys. */
  hintId: string;
  /** The ids of the items that were cancelled (all of them, also those the filters hide). */
  cancelledIds: ReadonlySet<string>;
  /** The server's text search: the field that matched, for the rows whose match is not in the title (said in the description and the tooltip). */
  matches?: ReadonlyMap<string, SearchHit> | null;
  /** `final`: the gesture or key step is done (the range can be written to the URL). */
  onRangeChange: (range: Range, final: boolean) => void;
  onAll: () => void;
  onToday: () => void;
  onSelect: (id: string) => void;
  onFit: (id: string) => void;
  onToggle: (id: string) => void;
}) {
  const [active, setActive] = useState<Active | null>(null);
  const [dragging, setDragging] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const axisRef = useRef<HTMLDivElement>(null);

  // The handlers below read the latest values from here, so they never act on stale ones.
  const latest = useRef({ range, width, onRangeChange });
  latest.current = { range, width, onRangeChange };
  /** The range of a gesture in progress, until the owner has rendered it. */
  const pending = useRef<Range | null>(null);
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const gesture = useRef<Gesture | null>(null);
  const suppressClick = useRef(false);
  const settleTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  const ticks = useMemo(() => axisTicks(range, width), [range, width]);
  const bars = useMemo(() => new Map(rows.map((r) => [r.id, barFor(r.node.item, now, range, width)] as [string, Bar])), [rows, now, range, width]);
  const { arrows, hidden } = useMemo(() => dependencyArrows(rows, bars), [rows, bars]);
  const todayX = xAtTime(now, range, width);

  const base = () => pending.current ?? latest.current.range;
  const timelineLeft = () => axisRef.current?.parentElement?.getBoundingClientRect().left ?? 0;
  const fractionAt = (clientX: number) => Math.min(1, Math.max(0, (clientX - timelineLeft()) / latest.current.width));
  const live = (r: Range) => {
    pending.current = r;
    latest.current.onRangeChange(r, false);
  };
  const settle = () => {
    clearTimeout(settleTimer.current);
    const r = pending.current ?? latest.current.range;
    pending.current = null;
    latest.current.onRangeChange(r, true);
  };
  const step = (r: Range) => {
    pending.current = null;
    latest.current.onRangeChange(r, true);
  };

  // The wheel needs a listener that may call preventDefault (React's are passive): without it the
  // browser would zoom the whole page on Ctrl+wheel.
  useEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      const w = latest.current.width;
      if (e.ctrlKey || e.metaKey) {
        e.preventDefault();
        live(zoomAround(base(), wheelFactor(e.deltaY, e.deltaMode), fractionAt(e.clientX), w));
      } else if (e.shiftKey || Math.abs(e.deltaX) > Math.abs(e.deltaY)) {
        e.preventDefault();
        const delta = e.deltaX !== 0 ? e.deltaX : e.deltaY;
        live(panBy(base(), -delta, w)); // wheel down or right: later
      } else {
        return; // a plain wheel scrolls the rows, as before
      }
      clearTimeout(settleTimer.current);
      settleTimer.current = setTimeout(settle, WHEEL_SETTLE_MS);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      el.removeEventListener("wheel", onWheel);
      clearTimeout(settleTimer.current);
    };
    // live, settle and fractionAt only read refs and props that are current through `latest`
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (!(e.target as Element).closest("[data-timeline]")) return;
    if (e.pointerType === "mouse" && e.button !== 0) return;
    suppressClick.current = false;
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    const r = base();
    if (pointers.current.size === 1) {
      gesture.current = { kind: "drag", startX: e.clientX, start: r, dragging: false };
    } else if (pointers.current.size === 2) {
      const [a, b] = [...pointers.current.values()];
      gesture.current = { kind: "pinch", distance: Math.max(1, Math.abs(a.x - b.x)), centreX: (a.x + b.x) / 2, start: r, moved: false };
      setDragging(true);
    }
  };

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (!pointers.current.has(e.pointerId)) return;
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    const g = gesture.current;
    if (!g) return;
    const w = latest.current.width;
    if (g.kind === "drag") {
      const dx = e.clientX - g.startX;
      if (!g.dragging && Math.abs(dx) < DRAG_THRESHOLD_PX) return;
      if (!g.dragging) {
        g.dragging = true;
        setDragging(true);
        rootRef.current?.setPointerCapture?.(e.pointerId);
      }
      live(panBy(g.start, dx, w));
    } else if (pointers.current.size >= 2) {
      const [a, b] = [...pointers.current.values()];
      const centre = (a.x + b.x) / 2;
      const zoomed = zoomAround(g.start, Math.abs(a.x - b.x) / g.distance, fractionAt(g.centreX), w);
      g.moved = true;
      live(panBy(zoomed, centre - g.centreX, w));
    }
  };

  const onPointerEnd = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (!pointers.current.delete(e.pointerId)) return;
    const g = gesture.current;
    if (g && pointers.current.size === 0) {
      gesture.current = null;
      setDragging(false);
      if ((g.kind === "drag" && g.dragging) || (g.kind === "pinch" && g.moved)) {
        suppressClick.current = true; // the click that follows a drag is not a click
        settle();
      }
    } else if (g?.kind === "pinch" && pointers.current.size === 1) {
      // one finger is left: carry on as a drag from where it is
      const [p] = [...pointers.current.values()];
      gesture.current = { kind: "drag", startX: p.x, start: base(), dragging: true };
    }
  };

  const onClickCapture = (e: ReactMouseEvent<HTMLDivElement>) => {
    if (suppressClick.current) {
      suppressClick.current = false;
      e.preventDefault();
      e.stopPropagation();
    }
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const t = e.target as HTMLElement;
    if (t.closest("input, select, textarea, [contenteditable]") || e.ctrlKey || e.metaKey || e.altKey) return;
    const r = base();
    const w = latest.current.width;
    switch (e.key) {
      case "+":
      case "=":
        step(zoomAround(r, KEY_ZOOM, 0.5, w));
        break;
      case "-":
      case "_":
        step(zoomAround(r, 1 / KEY_ZOOM, 0.5, w));
        break;
      case "ArrowRight":
        step(moveFraction(r, KEY_PAN));
        break;
      case "ArrowLeft":
        step(moveFraction(r, -KEY_PAN));
        break;
      case "0":
        onAll();
        break;
      case "t":
        onToday();
        break;
      case "f": {
        const id = t.closest("[data-row-id]")?.getAttribute("data-row-id");
        if (!id) return;
        onFit(id);
        break;
      }
      default:
        return;
    }
    e.preventDefault();
  };

  const show = (id: string) => setActive({ id, x: Math.max(0, bars.get(id)?.startX ?? 0) });
  const hide = () => setActive(null);
  const activeIndex = active ? rows.findIndex((r) => r.id === active.id) : -1;
  const activeRow = activeIndex >= 0 ? rows[activeIndex] : null;
  const description = (row: GanttRow) => {
    const d = describeBar(row.node.item, now);
    const missing = hidden.get(row.id);
    const lines = missing ? [...d.lines, `Dependency not in view: ${missing.join(", ")}`] : [...d.lines];
    // a dependency that was cancelled never gets done: the item stays blocked until it is removed
    for (const dep of row.node.item.blocked_by.filter((b) => cancelledIds.has(b))) {
      lines.push(`Dependency ${dep} was cancelled: it stays blocked until the dependency is removed`);
    }
    const matched = matchLine(matches?.get(row.id));
    if (matched) lines.push(matched);
    return { ...d, lines };
  };

  /** A part of a bar, cut to the visible width (null when it is outside). */
  const clip = (x: number, w: number) => {
    const x1 = Math.max(x, -EDGE_PX);
    const x2 = Math.min(x + w, width + EDGE_PX);
    return x2 > x1 ? { left: x1, width: x2 - x1 } : null;
  };

  const timelineCell = "relative min-w-0 flex-1 cursor-grab touch-pan-y overflow-hidden";

  return (
    <div
      ref={rootRef}
      data-testid="gantt-root"
      data-dragging={dragging ? "true" : undefined}
      className={cn("relative rounded-lg border bg-card [--gantt-left:12.5rem] md:[--gantt-left:18rem]", dragging && "cursor-grabbing [&_*]:cursor-grabbing")}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerEnd}
      onPointerCancel={onPointerEnd}
      onClickCapture={onClickCapture}
      onKeyDown={onKeyDown}
    >
      <div data-testid="gantt-scroll" className="max-h-[72vh] overflow-y-auto overflow-x-hidden">
        {/* the time axis */}
        <div className="sticky top-0 z-30 flex border-b bg-card" style={{ height: HEADER_HEIGHT }}>
          <div className="flex w-[var(--gantt-left)] shrink-0 items-end border-r bg-card px-3 pb-1 text-xs font-medium text-muted-foreground">Item</div>
          <div ref={timelineRef} data-timeline="" className={timelineCell}>
            <div
              ref={axisRef}
              role="group"
              aria-label="Time axis"
              aria-describedby={hintId}
              tabIndex={0}
              className="absolute inset-0 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
            >
              <div aria-hidden="true">
                {ticks.map((t) => (
                  <div
                    key={t.at}
                    data-testid="axis-tick"
                    className={cn("absolute top-0 border-l pl-1 text-[11px] leading-tight", t.major ? "border-foreground/40" : "border-border")}
                    style={{ left: t.x, height: TICKS_HEIGHT }}
                  >
                    <span className="block whitespace-nowrap font-medium">{t.label}</span>
                    {t.sublabel && <span className="block whitespace-nowrap text-muted-foreground">{t.sublabel}</span>}
                  </div>
                ))}
                {todayX >= 0 && todayX <= width && (
                  <span
                    data-testid="today-label"
                    className="absolute bottom-0.5 -translate-x-1/2 rounded-sm bg-primary px-1.5 text-[10px] font-medium leading-4 text-primary-foreground"
                    style={{ left: todayX }}
                  >
                    Today
                  </span>
                )}
              </div>
            </div>
          </div>
        </div>

        <div className="relative">
          <div role="treegrid" aria-label="Timeline">
            {rows.map((row) => {
              const item = row.node.item;
              const bar = bars.get(row.id)!;
              const d = description(row);
              const group = statusInfo(item.status).group;
              const stalled = item.status === "stalled";
              const descId = `gantt-desc-${item.id}`;
              const queue = bar.queue && clip(bar.queue.x, bar.queue.width);
              const run = bar.run && clip(bar.run.x, bar.run.width);
              const markerVisible = bar.marker && bar.marker.x >= -8 && bar.marker.x <= width + 8;
              const Icon = statusInfo(item.status).icon;
              return (
                <div
                  key={row.id}
                  role="row"
                  data-testid={`row-${row.id}`}
                  data-row-id={row.id}
                  aria-level={row.depth + 1}
                  aria-expanded={row.hasChildren ? row.expanded : undefined}
                  aria-selected={selectedId === row.id}
                  className={cn("group flex border-b last:border-b-0 hover:bg-accent/40 focus-within:bg-accent/40", selectedId === row.id && "bg-accent/30")}
                  style={{ height: ROW_HEIGHT }}
                  onMouseEnter={() => show(row.id)}
                  onMouseLeave={hide}
                  onFocus={(e) => {
                    show(row.id);
                    // the chevron and the fit button are not "the row": only the link and the bars select it
                    if (!(e.target as Element).closest("button")) onSelect(row.id);
                  }}
                  onBlur={(e) => {
                    if (!e.currentTarget.contains(e.relatedTarget)) hide();
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Escape") hide();
                  }}
                  onClickCapture={(e) => {
                    if ((e.target as Element).closest("button")) return;
                    onSelect(row.id);
                    if (e.altKey) {
                      // Alt+click fits the range to this item instead of opening the drawer
                      e.preventDefault();
                      e.stopPropagation();
                      onFit(row.id);
                    }
                  }}
                >
                  <div
                    role="rowheader"
                    // the indentation is a CSS variable, so it can be smaller on a phone
                    className="sticky left-0 z-20 flex w-[var(--gantt-left)] shrink-0 items-center gap-1 border-r bg-card pl-[calc(4px_+_var(--depth)*8px)] pr-1 group-hover:bg-accent group-focus-within:bg-accent md:pl-[calc(6px_+_var(--depth)*14px)]"
                    style={{ "--depth": row.depth } as CSSProperties}
                  >
                    {row.hasChildren ? (
                      <Button variant="ghost" size="icon" className="h-6 w-6 shrink-0" aria-label={`${row.expanded ? "Collapse" : "Expand"} ${item.id}`} onClick={() => onToggle(row.id)}>
                        {row.expanded ? <ChevronDown aria-hidden="true" className="h-4 w-4" /> : <ChevronRight aria-hidden="true" className="h-4 w-4" />}
                      </Button>
                    ) : (
                      <span aria-hidden="true" className="inline-block h-6 w-6 shrink-0" />
                    )}
                    <TaskLink
                      id={item.id}
                      aria-describedby={descId}
                      className="flex min-w-0 flex-1 items-center gap-1.5 rounded-sm text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                    >
                      <span className="max-md:sr-only">
                        <KindIcon kind={item.kind} />
                      </span>
                      <span className="shrink-0 font-mono text-xs">{item.id}</span> <span className={cn("truncate", row.hasChildren && "font-medium", item.status === "cancelled" && "text-muted-foreground line-through")}>{item.title}</span>
                    </TaskLink>
                    {/* Not a tab stop: the row's link is. The keyboard has the f key and Alt+click for the same thing. */}
                    <Button
                      variant="ghost"
                      size="icon"
                      tabIndex={-1}
                      className="hidden h-6 w-6 shrink-0 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 md:inline-flex"
                      aria-label={`Fit the chart to ${item.id}`}
                      title="Fit the chart to this item"
                      onClick={() => {
                        onSelect(row.id);
                        onFit(row.id);
                      }}
                    >
                      <Crosshair aria-hidden="true" className="h-3.5 w-3.5" />
                    </Button>
                    <span data-testid="status-icon" title={d.status} className={cn("shrink-0", GROUP_TEXT[group])}>
                      <Icon aria-hidden="true" className="h-4 w-4" />
                      <span className="sr-only">{d.status}</span>
                    </span>
                    <span id={descId} className="sr-only">
                      {[d.status, ...d.lines].join(". ")}
                    </span>
                  </div>

                  <div role="gridcell" data-timeline="" data-testid={`timeline-${item.id}`} className={timelineCell}>
                    {queue && (
                      <TaskLink
                        id={item.id}
                        tabIndex={-1}
                        aria-hidden="true"
                        draggable={false}
                        data-testid={`queue-${item.id}`}
                        className="absolute top-1/2 h-2.5 -translate-y-1/2 rounded-l-sm border border-dashed border-muted-foreground/60 bg-muted-foreground/20"
                        style={{ left: queue.left, width: queue.width }}
                      />
                    )}
                    {run && bar.run && bar.kind === "work" && (
                      <TaskLink
                        id={item.id}
                        tabIndex={-1}
                        aria-hidden="true"
                        draggable={false}
                        data-testid={`run-${item.id}`}
                        data-bar-kind="work"
                        data-status={item.status}
                        data-open={bar.run.open}
                        data-pattern={stalled ? "stalled" : undefined}
                        className={cn("absolute top-1/2 h-3.5 -translate-y-1/2 rounded-sm shadow-sm", bar.run.open && "rounded-r-none border-r-2 border-dashed border-foreground/60")}
                        style={{ left: run.left, width: run.width, ...runStyle(group, bar.run.open, stalled) }}
                      >
                        {bar.ticks > 0 && (
                          <span data-testid={`ticks-${item.id}`} className="pointer-events-none absolute inset-y-0 left-1 flex items-stretch gap-[3px] py-0.5">
                            {Array.from({ length: bar.ticks }, (_, i) => (
                              <i key={i} className="block w-[2px] rounded-full bg-background" />
                            ))}
                          </span>
                        )}
                      </TaskLink>
                    )}
                    {run && bar.run && bar.kind === "container" && (
                      <TaskLink
                        id={item.id}
                        tabIndex={-1}
                        aria-hidden="true"
                        draggable={false}
                        data-testid={`run-${item.id}`}
                        data-bar-kind="container"
                        data-status={item.status}
                        data-open={bar.run.open}
                        className={cn("absolute top-1/2 h-1.5 -translate-y-1/2 bg-foreground/70", bar.run.open && "border-r-2 border-dashed border-background")}
                        style={{ left: run.left, width: run.width }}
                      >
                        <span className="absolute -left-px -top-1 h-3.5 w-[3px] bg-foreground/70" />
                        <span className={cn("absolute -right-px -top-1 h-3.5 w-[3px]", bar.run.open ? "bg-transparent" : "bg-foreground/70")} />
                      </TaskLink>
                    )}
                    {bar.marker && markerVisible && (
                      <TaskLink
                        id={item.id}
                        tabIndex={-1}
                        aria-hidden="true"
                        draggable={false}
                        data-testid={`marker-${item.id}`}
                        data-status={item.status}
                        className="absolute top-1/2 flex h-3 w-3 -translate-y-1/2 items-center justify-center"
                        style={{ left: bar.marker.x - 6, width: 12 }}
                      >
                        <span className="block h-2.5 w-2.5 rotate-45 border-2 border-muted-foreground bg-card" />
                        {item.status === "blocked" && <Ban className="absolute left-3.5 h-3 w-3 text-status-blocked" />}
                      </TaskLink>
                    )}
                  </div>
                </div>
              );
            })}
          </div>

          {/* decoration over the rows: the grid, the dependency arrows and the today line; the same facts are in the text */}
          <div aria-hidden="true" className="pointer-events-none absolute inset-y-0 right-0 z-10 overflow-hidden" style={{ left: "var(--gantt-left)" }}>
            <svg data-testid="gantt-arrows" aria-hidden="true" width={width} height={rows.length * ROW_HEIGHT} className="absolute left-0 top-0 text-foreground">
              <defs>
                <marker id="gantt-arrowhead" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto">
                  <path d="M0 0 L8 4 L0 8 z" fill="currentColor" />
                </marker>
              </defs>
              {ticks.map((t) => (
                <line key={t.at} x1={t.x} x2={t.x} y1={0} y2={rows.length * ROW_HEIGHT} stroke="currentColor" strokeOpacity={t.major ? 0.18 : 0.08} />
              ))}
              {arrows
                .filter((a) => Math.max(a.x1, a.x2) > -50 && Math.min(a.x1, a.x2) < width + 50)
                .map((a) => (
                  <path key={a.key} data-arrow="" data-from={a.from} data-to={a.to} d={a.path} fill="none" stroke="currentColor" strokeOpacity={0.7} strokeWidth={1.25} markerEnd="url(#gantt-arrowhead)" />
                ))}
            </svg>
            {todayX >= 0 && todayX <= width && <div data-testid="today-line" className="absolute inset-y-0 w-px bg-primary" style={{ left: todayX }} />}
          </div>

          {activeRow && active && (
            <div
              data-testid="gantt-tooltip"
              aria-hidden="true"
              className="pointer-events-none absolute z-50 rounded-md border bg-card p-2 text-xs text-card-foreground shadow-md"
              style={{
                width: Math.min(TOOLTIP_WIDTH, width),
                left: `calc(var(--gantt-left) + ${Math.max(0, Math.min(active.x + 4, width - TOOLTIP_WIDTH))}px)`,
                top: activeIndex >= rows.length - 3 && rows.length > 6 ? activeIndex * ROW_HEIGHT - 4 : (activeIndex + 1) * ROW_HEIGHT + 4,
                transform: activeIndex >= rows.length - 3 && rows.length > 6 ? "translateY(-100%)" : undefined,
              }}
            >
              <p className="font-semibold">{description(activeRow).title}</p>
              <p className="mb-1 text-muted-foreground">{description(activeRow).status}</p>
              <ul className="space-y-0.5">
                {description(activeRow).lines.map((line) => (
                  <li key={line}>{line}</li>
                ))}
              </ul>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

