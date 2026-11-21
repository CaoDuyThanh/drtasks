export type RangePreset = "today" | "week" | "month" | "year" | "all" | "custom";

export interface ResolvedDateRange {
  preset: RangePreset;
  valid: boolean;
  fromDate: string | null;
  toDate: string | null;
  /** Inclusive UTC instant of local midnight on the first day. */
  from: string | null;
  /** Exclusive UTC instant of local midnight after the last day. */
  toExclusive: string | null;
  label: string;
}

const localDateKey = (date: Date): string =>
  `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;

const parseLocalDate = (value: string): Date | null => {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!match) return null;
  const date = new Date(Number(match[1]), Number(match[2]) - 1, Number(match[3]));
  return localDateKey(date) === value ? date : null;
};

const dateLabel = (from: string, to: string): string => {
  const start = parseLocalDate(from);
  const end = parseLocalDate(to);
  if (!start || !end) return "Choose a valid range";
  const format = (date: Date) => new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric", year: "numeric" }).format(date);
  return from === to ? format(start) : `${format(start)} – ${format(end)}`;
};

export function resolveDateRange(preset: RangePreset, now = new Date(), customFrom = "", customTo = ""): ResolvedDateRange {
  if (preset === "all") return { preset, valid: true, fromDate: null, toDate: null, from: null, toExclusive: null, label: "All time" };

  let from: Date;
  let to: Date;
  if (preset === "custom") {
    const first = parseLocalDate(customFrom);
    const last = parseLocalDate(customTo);
    if (!first || !last || customFrom > customTo) {
      return { preset, valid: false, fromDate: customFrom || null, toDate: customTo || null, from: null, toExclusive: null, label: "Choose a valid range" };
    }
    from = first;
    to = last;
  } else {
    const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
    if (preset === "today") {
      from = today;
      to = today;
    } else if (preset === "week") {
      const offset = (today.getDay() + 6) % 7;
      from = new Date(today.getFullYear(), today.getMonth(), today.getDate() - offset);
      to = new Date(from.getFullYear(), from.getMonth(), from.getDate() + 6);
    } else if (preset === "month") {
      from = new Date(today.getFullYear(), today.getMonth(), 1);
      to = new Date(today.getFullYear(), today.getMonth() + 1, 0);
    } else {
      from = new Date(today.getFullYear(), 0, 1);
      to = new Date(today.getFullYear(), 11, 31);
    }
  }
  const fromDate = localDateKey(from);
  const toDate = localDateKey(to);
  return {
    preset,
    valid: true,
    fromDate,
    toDate,
    from: from.toISOString(),
    toExclusive: new Date(to.getFullYear(), to.getMonth(), to.getDate() + 1).toISOString(),
    label: dateLabel(fromDate, toDate),
  };
}

/** The reporting date: finish/cancel date for closed work, creation date for open work. */
export function itemRangeDate(item: { status: string; created_at?: string | null; finished_at?: string | null; cancelled_at?: string | null }): string | null {
  const value = item.status === "done" ? item.finished_at ?? item.created_at : item.status === "cancelled" ? item.cancelled_at ?? item.created_at : item.created_at;
  if (!value) return null;
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? null : localDateKey(date);
}

export function matchesDateRange(item: Parameters<typeof itemRangeDate>[0], range: ResolvedDateRange): boolean {
  if (range.preset === "all") return true;
  if (!range.valid || !range.fromDate || !range.toDate) return false;
  const date = itemRangeDate(item);
  return date !== null && date >= range.fromDate && date <= range.toDate;
}
