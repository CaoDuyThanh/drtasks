import { useQuery } from "@tanstack/react-query";
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { FilterBar } from "@/components/FilterBar";
import { GanttChart } from "@/components/GanttChart";
import { GanttOverview } from "@/components/GanttOverview";
import { LoadError } from "@/components/LoadError";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { fetchTasks, type Task } from "@/lib/api";
import { hasFilters, matchesFilters } from "@/lib/filters";
import { resolveDateRange } from "@/lib/dateRange";
import { flattenRows } from "@/lib/gantt";
import {
  allRange,
  centerOn,
  clampRange,
  extentOf,
  formatRangeParams,
  fromInputValue,
  itemRange,
  lastRange,
  limitPan,
  parseRangeParams,
  parseZoom,
  presetRange,
  toInputValue,
  ZOOMS,
  type Range,
  type Zoom,
} from "@/lib/ganttRange";
import { useSearch } from "@/lib/search";
import { buildTree, parentIds, type TreeNode } from "@/lib/tree";
import { useElementWidth } from "@/lib/useElementWidth";
import { useFilters } from "@/lib/useFilters";

function GanttSkeleton() {
  return (
    <div data-testid="gantt-skeleton" role="group" aria-busy="true" aria-label="Loading the timeline" className="space-y-2 rounded-lg border bg-card p-3">
      {[0, 1, 2, 3, 4, 5].map((i) => (
        <div key={i} className="flex items-center gap-3">
          <Skeleton className="h-5 w-40" />
          <Skeleton className="h-4" style={{ marginLeft: `${i * 6}%`, width: `${30 - i * 3}%` }} />
        </div>
      ))}
    </div>
  );
}

const itemsOf = (nodes: TreeNode[]): Task[] => nodes.flatMap((n) => [n.item, ...itemsOf(n.children)]);
/** The URL holds seconds, so the view that was written is the view that is read back. */
const toSeconds = (r: Range): Range => ({ from: Math.round(r.from / 1000) * 1000, to: Math.round(r.to / 1000) * 1000 });
const urlKey = (from: string | null, to: string | null, zoom: string | null) => `${from}|${to}|${zoom}`;

type Field = "from" | "to";
interface FieldError {
  field: Field;
  message: string;
}

/**
 * `/gantt`: the actual timeline of the work, as a tree. Read-only. The filters and the drawer are
 * those of the other views. What is visible is one time range: it comes from the URL (`from=` and
 * `to=`, ISO timestamps; or `zoom=day|week|month`, a preset around now), or, when the URL has
 * neither, it is "All" (the whole span of the shown rows), which refits when the filters change
 * but not when the data refreshes. The chart, the overview strip, the From and To inputs and the
 * buttons all change this one range.
 */
export function Gantt() {
  const { filters, params, setFilters, setParams } = useFilters();
  const query = useQuery({ queryKey: ["tasks"], queryFn: ({ signal }) => fetchTasks(signal) });
  const tasks = query.data;
  const hintId = useId();
  const errorId = useId();

  // "now" moves every half minute, and when new data arrives, so running bars grow
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(timer);
  }, []);
  useEffect(() => setNow(Date.now()), [query.dataUpdatedAt]);

  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({});
  const search = useSearch(filters.q);
  const dateRange = resolveDateRange(filters.range, new Date(), filters.rangeFrom, filters.rangeTo);
  const roots = useMemo(() => (tasks ? buildTree(tasks, (t) => matchesFilters(t, filters, { hideCancelled: true, hits: search.hits, dateRange })) : []), [tasks, filters, search.hits, dateRange]);
  const items = useMemo(() => itemsOf(roots), [roots]);
  const rows = useMemo(() => flattenRows(roots, (id) => collapsed[id] !== true), [roots, collapsed]);
  const parents = useMemo(() => parentIds(roots), [roots]);
  const cancelledIds = useMemo(() => new Set((tasks ?? []).filter((t) => t.status === "cancelled").map((t) => t.id)), [tasks]);

  const [timelineEl, setTimelineEl] = useState<HTMLDivElement | null>(null);
  const width = useElementWidth(timelineEl);
  const widthRef = useRef(width);
  widthRef.current = width;

  // ----- the visible range -----
  const paramFrom = params.get("from");
  const paramTo = params.get("to");
  const paramZoom = params.get("zoom");
  const key = urlKey(paramFrom, paramTo, paramZoom);
  const lastKey = useRef(key);
  /** A range somebody chose: from the URL, a gesture, a button or the inputs. */
  const [custom, setCustom] = useState<Range | null>(() => parseRangeParams(paramFrom, paramTo));
  /** A gesture in progress: shown, not yet written to the URL. */
  const [draft, setDraft] = useState<Range | null>(null);
  /** Bumped by "All": the default view is fitted again. */
  const [fitTick, setFitTick] = useState(0);
  const preset: Zoom | null = custom ? null : parseZoom(paramZoom);

  // "All" is fitted once and then held, so a data refresh does not move the view; a filter does refit it.
  const fitKey = `${JSON.stringify(filters)}|${fitTick}|${tasks ? 1 : 0}`;
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const auto = useMemo(() => allRange(items, Date.now()), [fitKey]);
  const dataExtent = useMemo(() => extentOf(items, now), [items, now]);

  const range = useMemo(() => {
    const wanted = draft ?? custom ?? (preset ? presetRange(preset, now, width) : auto);
    return clampRange(wanted, width);
  }, [draft, custom, preset, now, width, auto]);

  // The URL changed from outside (the back button, a link): read it again.
  useEffect(() => {
    if (key === lastKey.current) return;
    lastKey.current = key;
    setCustom(parseRangeParams(paramFrom, paramTo));
    setDraft(null);
    setEdit({});
    setError(null);
  }, [key, paramFrom, paramTo]);

  /** Show a range and write it to the URL (`zoom=` goes: a range is not a preset). */
  const commit = useCallback(
    (r: Range, replace: boolean) => {
      const next = toSeconds(limitPan(clampRange(r, widthRef.current), dataExtent));
      const p = formatRangeParams(next);
      lastKey.current = urlKey(p.from, p.to, null);
      setCustom(next);
      setDraft(null);
      setParams({ from: p.from, to: p.to, zoom: null }, replace);
    },
    [dataExtent, setParams],
  );

  /** From the chart and the overview: a gesture in progress (`final` false) or its end. */
  const change = useCallback(
    (r: Range, final: boolean) => {
      if (final) commit(r, true);
      else setDraft(limitPan(clampRange(r, widthRef.current), dataExtent));
    },
    [commit, dataExtent],
  );

  // ----- the From and To inputs -----
  /** What is typed and not applied (an invalid value stays until it is fixed). */
  const [edit, setEdit] = useState<Partial<Record<Field, string>>>({});
  const [error, setError] = useState<FieldError | null>(null);
  const valueOf = (field: Field) => edit[field] ?? toInputValue(range[field]);

  const onField = (field: Field, text: string) => {
    const typed = { ...edit, [field]: text };
    // an end that was not typed keeps its exact value (the input only shows it to the minute)
    const from = typed.from === undefined ? range.from : fromInputValue(typed.from);
    const to = typed.to === undefined ? range.to : fromInputValue(typed.to);
    if (Number.isNaN(field === "from" ? from : to)) {
      setEdit(typed);
      setError({ field, message: `${field === "from" ? "From" : "To"} must be a valid date and time.` });
    } else if (Number.isNaN(from) || Number.isNaN(to)) {
      setEdit(typed); // the other field is still invalid: it has its own message
      setError({ field: field === "from" ? "to" : "from", message: `${field === "from" ? "To" : "From"} must be a valid date and time.` });
    } else if (from >= to) {
      setEdit(typed);
      setError({ field, message: "From must be before To." });
    } else {
      setEdit({});
      setError(null);
      // the other end stays as it is shown (a range from the inputs keeps what is not typed)
      commit({ from, to }, false);
    }
  };

  // ----- buttons -----
  const forget = () => {
    setEdit({});
    setError(null);
  };
  const choosePreset = (zoom: Zoom) => {
    forget();
    lastKey.current = urlKey(null, null, zoom);
    setCustom(null);
    setDraft(null);
    setParams({ zoom, from: null, to: null });
  };
  const showLast = (hours: number) => {
    forget();
    commit(lastRange(hours, now), false);
  };
  const showAll = () => {
    forget();
    lastKey.current = urlKey(null, null, null);
    setCustom(null);
    setDraft(null);
    setFitTick((n) => n + 1);
    setParams({ from: null, to: null, zoom: null });
  };
  const showToday = () => {
    if (preset) return; // a preset is already around now
    commit(centerOn(range, now), false);
  };

  // ----- the selection: the row that was focused or clicked last (and is still shown) -----
  const [selected, setSelected] = useState<string | null>(null);
  const selectedId = selected !== null && rows.some((r) => r.id === selected) ? selected : null;
  const fit = (id: string) => {
    const item = items.find((t) => t.id === id);
    const r = item ? itemRange(item, now) : null;
    if (r) {
      forget();
      commit(r, false);
    }
  };

  const toggle = (id: string) => setCollapsed((prev) => ({ ...prev, [id]: !(prev[id] ?? false) }));
  const extent = useMemo<Range>(() => {
    const whole = allRange(items, now);
    return { from: Math.min(whole.from, range.from), to: Math.max(whole.to, range.to) };
  }, [items, now, range]);

  return (
    <main className="container max-w-none space-y-4 py-6">
      <h1 className="text-xl font-semibold tracking-tight">Gantt</h1>
      <FilterBar tasks={tasks ?? []} filters={filters} onChange={setFilters} showCancelledSwitch />

      <div className="flex flex-wrap items-start gap-x-4 gap-y-3">
        <div role="group" aria-label="Time range" className="flex flex-wrap items-start gap-3">
          {(["from", "to"] as const).map((field) => {
            const invalid = error?.field === field;
            const id = `gantt-${field}`;
            return (
              <div key={field} className="flex flex-col gap-1">
                <label htmlFor={id} className="text-xs font-medium text-muted-foreground">
                  {field === "from" ? "From" : "To"}
                </label>
                <Input
                  id={id}
                  type="datetime-local"
                  value={valueOf(field)}
                  aria-invalid={invalid}
                  aria-describedby={invalid ? errorId : undefined}
                  className="w-[13.5rem] [color-scheme:light] dark:[color-scheme:dark]"
                  onChange={(e) => onField(field, e.target.value)}
                />
              </div>
            );
          })}
        </div>
        <div className="flex flex-wrap items-end gap-2 self-end">
          <div role="group" aria-label="Quick ranges" className="flex flex-wrap gap-2">
            <Button variant="outline" size="sm" onClick={() => showLast(24)}>
              Last 24 h
            </Button>
            <Button variant="outline" size="sm" onClick={() => showLast(7 * 24)}>
              Last 7 days
            </Button>
            <Button variant="outline" size="sm" onClick={() => showLast(30 * 24)}>
              Last 30 days
            </Button>
            <Button variant="outline" size="sm" onClick={showAll}>
              All
            </Button>
            <Button variant="outline" size="sm" onClick={showToday}>
              Today
            </Button>
            <Button variant="outline" size="sm" disabled={selectedId === null} onClick={() => selectedId && fit(selectedId)}>
              Fit selected
            </Button>
          </div>
          <div role="group" aria-label="Zoom presets" className="flex gap-2">
            {ZOOMS.map((z) => (
              <Button key={z.key} variant="outline" size="sm" aria-pressed={preset === z.key} className={preset === z.key ? "bg-accent" : undefined} onClick={() => choosePreset(z.key)}>
                {z.label}
              </Button>
            ))}
          </div>
          {parents.length > 0 && (
            <div className="flex gap-2">
              <Button variant="outline" size="sm" onClick={() => setCollapsed({})}>
                Expand all
              </Button>
              <Button variant="outline" size="sm" onClick={() => setCollapsed(Object.fromEntries(parents.map((id) => [id, true])))}>
                Collapse all
              </Button>
            </div>
          )}
        </div>
      </div>
      {error && (
        <p id={errorId} role="alert" className="text-sm text-destructive">
          {error.message}
        </p>
      )}

      {query.isError && <LoadError hasData={!!tasks} onRetry={() => void query.refetch()} />}
      {query.isPending && <GanttSkeleton />}

      {tasks && tasks.length === 0 && (
        <p className="rounded-lg border border-dashed p-8 text-center text-muted-foreground">
          No items yet. Items created with the drtasks CLI show up here by themselves.
        </p>
      )}
      {tasks && tasks.length > 0 && rows.length === 0 && (
        <p className="rounded-lg border border-dashed p-8 text-center text-muted-foreground">
          {hasFilters(filters) ? 'No items match these filters. Use "Clear filters" to see everything.' : "Nothing to show."}
        </p>
      )}
      {rows.length > 0 && (
        <>
          <GanttOverview rows={rows} range={range} extent={extent} now={now} chartWidth={width} onChange={change} />
          <GanttChart
            rows={rows}
            range={range}
            width={width}
            now={now}
            selectedId={selectedId}
            timelineRef={setTimelineEl}
            hintId={hintId}
            cancelledIds={cancelledIds}
            matches={search.hits}
            onRangeChange={change}
            onAll={showAll}
            onToday={showToday}
            onSelect={setSelected}
            onFit={fit}
            onToggle={toggle}
          />
          <p id={hintId} className="text-xs text-muted-foreground">
            <strong className="font-medium">Keyboard</strong> (on the time axis or a row): <kbd>+</kbd> and <kbd>-</kbd> zoom, <kbd>←</kbd> and <kbd>→</kbd> move, <kbd>0</kbd> shows all, <kbd>t</kbd> goes to today,{" "}
            <kbd>f</kbd> fits the chart to the focused row. Mouse: Ctrl and the wheel zoom, Shift and the wheel move, drag the background to move. Alt and a click on a row fit it.
          </p>
        </>
      )}
    </main>
  );
}
