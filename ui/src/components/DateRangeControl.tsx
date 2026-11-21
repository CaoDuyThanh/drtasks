import { Input, Select } from "@/components/ui/input";
import { HEADER_DATE, HEADER_GROUP, HEADER_LABEL, HEADER_SELECT } from "@/components/headerControl";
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
    <div className="flex min-w-0 flex-wrap items-center gap-x-6 gap-y-2" aria-label="Summary time range">
      <div className={HEADER_GROUP}>
        <label htmlFor="summary-range" className={HEADER_LABEL}>Time range</label>
        <Select id="summary-range" value={range} onChange={(event) => onChange(event.target.value as RangePreset)} className={HEADER_SELECT}>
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
          <div className={HEADER_GROUP}>
            <label htmlFor="range-from-date" className={HEADER_LABEL}>From date</label>
            <Input id="range-from-date" type="date" className={HEADER_DATE} value={from} onChange={(event) => onChange("custom", event.target.value, to)} />
          </div>
          <div className={HEADER_GROUP}>
            <label htmlFor="range-to-date" className={HEADER_LABEL}>To date</label>
            <Input id="range-to-date" type="date" className={HEADER_DATE} value={to} onChange={(event) => onChange("custom", from, event.target.value)} />
          </div>
        </>
      )}
      <span aria-live="polite" className="text-xs text-muted-foreground">{label}</span>
    </div>
  );
}
