import { useState } from "react";
import { NotAvailable, TokenCount } from "@/components/CostSection";
import { TaskLink } from "@/components/TaskLink";
import { formatTokens } from "@/lib/format";
import { averagePieces, chartTop, dayBillable, dayLabel, labelStep, RANGE_OPTIONS, withoutCostNote, type DaySeries, type TokensData } from "@/lib/tokens";
import { cn } from "@/lib/utils";

/** The drawing of the graph, in its own units: the svg scales it to the width. */
const W = 640;
const H = 220;
const PAD = { top: 12, right: 12, bottom: 28, left: 56 };

/** The words of one day, for the readout and for the buttons that carry the hover and the focus. */
function describeDay(d: DaySeries): string {
  const avg = d.avg_billable_per_completed === null ? "not available" : `${formatTokens(d.avg_billable_per_completed)} per completed task`;
  return `${dayLabel(d.date)}: work ${formatTokens(d.work.billable)}, review ${formatTokens(d.review.billable)}, ${d.completed} completed, average ${avg}`;
}

function pct(value: number, total: number): string {
  return `${((value / total) * 100).toFixed(4)}%`;
}

/** Stacked bars per day (work at the bottom, review on top, a 2 px gap between) and the average line. */
function Graph({ series, days }: { series: DaySeries[]; days: number }) {
  const [active, setActive] = useState<number | null>(null);
  const top = chartTop(series);
  const plotW = W - PAD.left - PAD.right;
  const plotH = H - PAD.top - PAD.bottom;
  const slot = plotW / Math.max(1, series.length);
  const barW = Math.max(2, slot * 0.6);
  const x = (i: number) => PAD.left + slot * i + (slot - barW) / 2;
  const cx = (i: number) => PAD.left + slot * i + slot / 2;
  const y = (v: number) => PAD.top + plotH - (v / top) * plotH;
  const pieces = averagePieces(series, cx, y);
  const step = labelStep(days);
  const ticks = [0, top / 2, top];
  const total = series.reduce((sum, d) => sum + dayBillable(d), 0);
  const summary = `${formatTokens(total)} billable tokens over ${days} days; the average per completed task is drawn as a line where a day has one.`;

  return (
    <figure className="min-w-0">
      <div className="relative">
        <svg viewBox={`0 0 ${W} ${H}`} role="img" aria-labelledby="tokens-graph-title tokens-graph-desc" className="h-auto w-full text-foreground">
          <title id="tokens-graph-title">Tokens per day, work and review</title>
          <desc id="tokens-graph-desc">{summary}</desc>
          {ticks.map((v) => (
            <g key={v}>
              <line x1={PAD.left} x2={W - PAD.right} y1={y(v)} y2={y(v)} stroke="currentColor" strokeOpacity={0.12} />
              <text x={PAD.left - 6} y={y(v) + 4} textAnchor="end" fontSize={11} fill="currentColor" className="text-muted-foreground">
                {formatTokens(v)}
              </text>
            </g>
          ))}
          {series.map((d, i) => {
            const workH = (d.work.billable / top) * plotH;
            const reviewH = (d.review.billable / top) * plotH;
            const baseline = PAD.top + plotH;
            return (
              <g key={d.date} data-testid={`day-${i}`}>
                {workH > 0 && <rect x={x(i)} y={baseline - workH} width={barW} height={workH} rx={2} style={{ fill: "var(--chart-work)" }} />}
                {reviewH > 0 && (
                  <rect x={x(i)} y={baseline - workH - reviewH + (workH > 0 ? 2 : 0)} width={barW} height={Math.max(0, reviewH - (workH > 0 ? 2 : 0))} rx={2} style={{ fill: "var(--chart-review)" }} />
                )}
              </g>
            );
          })}
          {pieces.map((piece, k) => (
            <polyline key={k} fill="none" stroke="currentColor" strokeWidth={2} points={piece.map((p) => `${p.x},${p.y}`).join(" ")} />
          ))}
          {pieces.flat().map((p) => (
            <circle key={p.day} cx={p.x} cy={p.y} r={3} fill="currentColor" />
          ))}
          {series.map((d, i) =>
            i % step === 0 ? (
              <text key={d.date} x={cx(i)} y={H - 8} textAnchor="middle" fontSize={11} fill="currentColor" className="text-muted-foreground">
                {dayLabel(d.date)}
              </text>
            ) : null,
          )}
        </svg>
        {/* the hover and focus layer: one button per day, over its column of the plot */}
        <div
          className="absolute grid"
          style={{
            left: pct(PAD.left, W),
            right: pct(PAD.right, W),
            top: pct(PAD.top, H),
            bottom: pct(PAD.bottom, H),
            gridTemplateColumns: `repeat(${Math.max(1, series.length)}, minmax(0, 1fr))`,
          }}
        >
          {series.map((d, i) => (
            <button
              key={d.date}
              type="button"
              aria-label={describeDay(d)}
              onPointerEnter={() => setActive(i)}
              onPointerLeave={() => setActive(null)}
              onFocus={() => setActive(i)}
              onBlur={() => setActive(null)}
              className="h-full w-full rounded-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            />
          ))}
        </div>
      </div>
      <figcaption className="mt-2 min-h-[1.25rem] text-xs text-muted-foreground" aria-hidden="true">
        {active !== null ? describeDay(series[active]) : "Hover or focus a day for its numbers."}
      </figcaption>
      <p className="mt-1 flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
        <span className="inline-flex items-center gap-1.5">
          <span aria-hidden="true" className="inline-block h-2.5 w-2.5 rounded-sm" style={{ background: "var(--chart-work)" }} />
          Work
        </span>
        <span className="inline-flex items-center gap-1.5">
          <span aria-hidden="true" className="inline-block h-2.5 w-2.5 rounded-sm" style={{ background: "var(--chart-review)" }} />
          Review
        </span>
        <span className="inline-flex items-center gap-1.5">
          <span aria-hidden="true" className="inline-block h-0.5 w-4 bg-foreground" />
          Average per completed task
        </span>
      </p>
    </figure>
  );
}

/** The same numbers as the graph, one row per day. A day with no known average says n/a, never 0. */
function DayTable({ series }: { series: DaySeries[] }) {
  return (
    <div className="max-h-80 overflow-auto">
      <table className="w-full text-sm">
        <caption className="sr-only">Tokens per day</caption>
        <thead className="text-xs uppercase tracking-wide text-muted-foreground">
          <tr>
            <th scope="col" className="px-2 py-1.5 text-left font-medium">Day</th>
            <th scope="col" className="px-2 py-1.5 text-right font-medium">Work</th>
            <th scope="col" className="px-2 py-1.5 text-right font-medium">Review</th>
            <th scope="col" className="px-2 py-1.5 text-right font-medium">Completed</th>
            <th scope="col" className="px-2 py-1.5 text-right font-medium">Average per completed</th>
          </tr>
        </thead>
        <tbody>
          {series.map((d) => (
            <tr key={d.date} className="border-t">
              <th scope="row" className="px-2 py-1.5 text-left font-normal">{dayLabel(d.date)}</th>
              <td className="px-2 py-1.5 text-right"><TokenCount value={d.work.billable} /></td>
              <td className="px-2 py-1.5 text-right"><TokenCount value={d.review.billable} /></td>
              <td className="px-2 py-1.5 text-right tabular-nums">{d.completed}</td>
              <td className="px-2 py-1.5 text-right">
                {d.avg_billable_per_completed === null ? <NotAvailable /> : <TokenCount value={d.avg_billable_per_completed} />}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/**
 * The Tokens part of the dashboard: the totals, the five items that cost most, and the graph of the
 * range (stacked work and review per day, the average per completed task as a line), with a table view
 * of the same numbers. Unknown counts are never drawn as 0; the note says how many items were left out.
 */
export function TokensSection({ tokens, days, onRange }: { tokens: TokensData; days: number; onRange: (days: number) => void }) {
  const [table, setTable] = useState(false);
  const note = withoutCostNote(tokens.without_cost);
  const { totals } = tokens;
  return (
    <section aria-labelledby="dash-tokens" className="min-w-0 rounded-lg border bg-card p-4 text-card-foreground lg:col-span-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id="dash-tokens" className="text-sm font-semibold">Tokens</h2>
        <div role="group" aria-label="Range" className="flex gap-1">
          {RANGE_OPTIONS.map((r) => (
            <button
              key={r}
              type="button"
              aria-pressed={r === days}
              onClick={() => onRange(r)}
              className={cn(
                "rounded-md border px-2.5 py-1 text-xs font-medium focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
                r === days ? "border-foreground bg-foreground text-background" : "hover:bg-accent",
              )}
            >
              {r} days
            </button>
          ))}
        </div>
      </div>

      <dl className="mt-3 grid grid-cols-2 gap-x-6 gap-y-2 text-sm sm:grid-cols-4">
        <div>
          <dt className="text-xs text-muted-foreground">Billable</dt>
          <dd className="font-semibold"><TokenCount value={totals.total.billable} /></dd>
        </div>
        <div>
          <dt className="text-xs text-muted-foreground">Work</dt>
          <dd><TokenCount value={totals.work.billable} /></dd>
        </div>
        <div>
          <dt className="text-xs text-muted-foreground">Review</dt>
          <dd><TokenCount value={totals.review.billable} /></dd>
        </div>
        <div>
          <dt className="text-xs text-muted-foreground">Completed</dt>
          <dd className="tabular-nums">{totals.completed}</dd>
        </div>
      </dl>
      {note && <p className="mt-2 text-xs text-muted-foreground">{note}</p>}

      <div className="mt-4 grid gap-6 lg:grid-cols-[minmax(0,1fr)_16rem]">
        <div className="min-w-0">
          <div className="mb-2 flex justify-end">
            <button
              type="button"
              aria-pressed={table}
              onClick={() => setTable((t) => !t)}
              className="rounded-md border px-2.5 py-1 text-xs font-medium hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            >
              {table ? "Show graph" : "Show as table"}
            </button>
          </div>
          {table ? <DayTable series={tokens.series} /> : <Graph series={tokens.series} days={days} />}
        </div>

        <div className="min-w-0">
          <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">Top items</h3>
          {tokens.top.length === 0 ? (
            <p className="mt-2 text-sm text-muted-foreground">No token counts in this range.</p>
          ) : (
            <ol className="mt-2 space-y-2 text-sm">
              {tokens.top.map((t) => (
                <li key={t.id} className="flex items-baseline justify-between gap-2">
                  <span className="min-w-0 truncate">
                    <TaskLink id={t.id} className="font-mono text-xs underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                      {t.id}
                    </TaskLink>{" "}
                    <span className="text-muted-foreground" title={t.title}>{t.title}</span>
                  </span>
                  <span className="shrink-0 tabular-nums"><TokenCount value={t.billable} /></span>
                </li>
              ))}
            </ol>
          )}
        </div>
      </div>
    </section>
  );
}
