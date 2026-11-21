import { Input, Select } from "@/components/ui/input";
import type { RangePreset } from "@/lib/dateRange";

export function DateRangeControl({
  range,
  from,
  to,
  label,
  onChange,
}: {
  range: RangePreset;
  from: string;
  to: string;
  label: string;
  onChange: (range: RangePreset, from?: string, to?: string) => void;
}) {
  return (
    <div className="flex min-w-0 flex-wrap items-end gap-2" aria-label="Summary time range">
      <div className="flex min-w-[8.5rem] flex-col gap-1">
        <label htmlFor="summary-range" className="text-xs font-medium text-muted-foreground">Time range</label>
        <Select
          id="summary-range"
          value={range}
          onChange={(event) => onChange(event.target.value as RangePreset)}
          className="h-8 py-0 text-sm"
        >
          <option value="today">Today</option>
          <option value="week">This week</option>
          <option value="month">This month</option>
          <option value="year">This year</option>
          <option value="all">All time</option>
          <option value="custom">Custom range</option>
        </Select>
      </div>
      {range === "custom" && (
        <>
          <div className="flex min-w-0 flex-col gap-1">
            <label htmlFor="range-from-date" className="text-xs font-medium text-muted-foreground">From date</label>
            <Input id="range-from-date" type="date" className="h-8 w-[9.5rem] py-0 text-sm" value={from} onChange={(event) => onChange("custom", event.target.value, to)} />
          </div>
          <div className="flex min-w-0 flex-col gap-1">
            <label htmlFor="range-to-date" className="text-xs font-medium text-muted-foreground">To date</label>
            <Input id="range-to-date" type="date" className="h-8 w-[9.5rem] py-0 text-sm" value={to} onChange={(event) => onChange("custom", from, event.target.value)} />
          </div>
        </>
      )}
      <span aria-live="polite" className="pb-1 text-xs text-muted-foreground">{label}</span>
    </div>
  );
}
